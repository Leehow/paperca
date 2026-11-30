// The assistant: a small chat window in the bottom-right corner (crates/agent, docs/m4-agent.md)
// that searches the library and reads full text with tools. Each paper has its own
// conversations, the rest of the app shares one set; each conversation is a small tab, kept in
// the database (closing a tab deletes it). Every message carries what the user is looking at,
// so "这一页" / "这篇" resolve.

import { useEffect, useLayoutEffect, useRef, useState } from "react";
import Markdown, { type Components } from "react-markdown";
import rehypeKatex from "rehype-katex";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import "katex/dist/katex.min.css";
import { api, errText, listen, type AgentBackend, type AgentBackendInfo, type AgentContext, type AgentEvent, type AgentHistoryTurn } from "./api";
import { MOD } from "./format";
import { isRemote } from "./remote";
import { MAX_PICS, MAX_TOTAL_BYTES, dragHasFiles, droppedInAssistant, imageFiles, preparePic, type Pic } from "./images";
import { RESIZING } from "./resize";
import { uiGet, uiSet } from "./uistate";
import { getWork, openWeb, openWork } from "./works";

type Item =
  | { type: "reasoning"; text: string }
  | { type: "text"; text: string }
  | { type: "tool"; id: string; name: string; args: Record<string, unknown>; summary: string | null; ok: boolean | null };

/** `pics`: thumbnails (`data:` URLs) of what was just sent; `picNames`: stored pictures of a past turn. */
type Turn = { q: string; where: string; items: Item[]; running: boolean; usage: string | null; error: string | null; pics?: string[]; picNames?: string[] };

const N = (v: unknown) => (typeof v === "number" ? v : Number(v));

const BACKEND_NAME: Record<AgentBackend, string> = { paperca: "Paperca", codex: "Codex", grok: "Grok" };
const BACKEND_KEY = "agentBackend";
const ENABLED_KEY = "agentEnabled";
const ENABLED_EVENT = "paperca-agent-enabled";
/** Whether Codex / Grok is offered in the chat (the settings' 助手 switches; on by default). */
export const agentEnabled = (b: "codex" | "grok"): boolean => uiGet<Record<string, boolean>>(ENABLED_KEY)?.[b] !== false;
export function setAgentEnabled(b: "codex" | "grok", on: boolean) {
  uiSet(ENABLED_KEY, { ...uiGet<Record<string, boolean>>(ENABLED_KEY), [b]: on });
  window.dispatchEvent(new Event(ENABLED_EVENT));
}
const savedBackend = (): AgentBackend => {
  const b = uiGet<string>(BACKEND_KEY);
  return (b === "codex" || b === "grok") && agentEnabled(b) ? b : "paperca";
};

const fromHistory = (h: AgentHistoryTurn[]): Turn[] =>
  h.map((t) => ({
    q: t.q,
    picNames: t.images,
    where: "",
    items: t.items.map((it): Item => (it.type === "text" ? it : { ...it, summary: "", ok: true })),
    running: false,
    usage: null,
    error: null,
  }));

/** The pictures of a question: just-sent ones from memory, stored ones read back by name. */
function Thumbs(props: { urls?: string[]; names?: string[] }) {
  const [loaded, setLoaded] = useState<Record<string, string>>({});
  useEffect(() => {
    let live = true;
    for (const n of props.names ?? []) api.agentImage(n).then((u) => live && setLoaded((m) => ({ ...m, [n]: u })), () => {});
    return () => {
      live = false;
    };
  }, [props.names]);
  const urls = props.urls ?? (props.names ?? []).map((n) => loaded[n] ?? "");
  if (!urls.length) return null;
  return (
    <div className="ask-pics">
      {urls.map((u, i) => (u ? <img key={i} src={u} alt="发给助手的图片" /> : <span key={i} className="ask-pic-gone" />))}
    </div>
  );
}

/** Remembers paper titles so tool lines and citation chips can name the paper. */
function useTitle(id: number | null) {
  const [title, setTitle] = useState<string | null>(null);
  useEffect(() => {
    if (id === null || !Number.isFinite(id)) return;
    let live = true;
    getWork(id).then((w) => live && setTitle(w.title), () => {});
    return () => {
      live = false;
    };
  }, [id]);
  return title;
}

function PaperName(props: { id: number }) {
  const t = useTitle(props.id);
  return <>{t ? `《${t.length > 28 ? `${t.slice(0, 28)}…` : t}》` : `论文 ${props.id}`}</>;
}

function ToolLine(props: { item: Extract<Item, { type: "tool" }> }) {
  const { name, args, summary, ok } = props.item;
  const id = args.paper_id !== undefined ? N(args.paper_id) : null;
  const q = typeof args.query === "string" ? `「${args.query}」` : "";
  const what =
    name === "search_library" ? <>检索论文库{q}</> :
    name === "semantic_search" ? <>按意思找{q}</> :
    name === "list_papers" ? <>浏览论文库</> :
    name === "get_paper" && id !== null ? <>查看<PaperName id={id} /></> :
    name === "read_pages" && id !== null ? <>读<PaperName id={id} />第 {N(args.from)}{N(args.to) !== N(args.from) ? `–${N(args.to)}` : ""} 页</> :
    name === "view_pages" && id !== null ? <>看<PaperName id={id} />的页面图片</> :
    name === "find_in_paper" && id !== null ? <>在<PaperName id={id} />里找{q}</> :
    name === "open_paper" && id !== null ? <>打开<PaperName id={id} /></> :
    name === "read_web_page" ? <>读当前网页</> :
    name === "shell" && typeof args.command === "string" ? <>运行 <code>{args.command.length > 60 ? `${args.command.slice(0, 60)}…` : args.command}</code></> :
    name === "web_search" ? <>上网搜索{q}</> :
    name === "web_fetch" && typeof args.url === "string" && !args.url.startsWith("file:") ? <>读网页 {args.url}</> :
    name === "web_fetch" || name === "search_tool" ? <>查看可用的工具</> :
    <>{name}</>;
  return (
    <li className={`tool-line${ok === false ? " bad" : ""}${ok === null ? " live" : ""}`}>
      <span className="tool-what">{what}</span>
      {summary && !(name === "get_paper" && ok) && <span className="tool-summary">{summary}</span>}
    </li>
  );
}

function Cite(props: { id: number; page: number | null }) {
  const title = useTitle(props.id);
  const [err, setErr] = useState<string | null>(null);
  const short = title ? (title.length > 18 ? `${title.slice(0, 18)}…` : title) : `论文 ${props.id}`;
  return (
    <button
      className="cite"
      title={err ?? `${title ?? ""}${props.page ? ` 第 ${props.page} 页` : ""}`}
      onClick={() => openWork(props.id, props.page).catch((e) => setErr(errText(e)))}
    >
      {short}
      {props.page && <span className="cite-page">p.{props.page}</span>}
    </button>
  );
}

// Answers are Markdown with LaTeX math; `[[paper:ID#pN]]` citations become chips, web links
// open in the built-in browser.
const CITE = /\[\[paper:(\d+)(?:#p(\d+))?\]\]/g;

/** Citations as links our renderer knows; `\(..\)` / `\[..\]` math as `$..$` / `$$..$$`. */
function prepare(text: string): string {
  return text
    .replace(CITE, (_, id: string, page?: string) => `[${id}](paperca:${id}${page ? `#p${page}` : ""})`)
    .replace(/\\\[([\s\S]+?)\\\]/g, (_, m: string) => `\n$$\n${m.trim()}\n$$\n`)
    .replace(/\\\(([\s\S]+?)\\\)/g, (_, m: string) => `$${m.trim()}$`);
}

const MD_COMPONENTS: Components = {
  a: ({ href, children }) => {
    const m = href?.match(/^paperca:(\d+)(?:#p(\d+))?$/);
    if (m) return <Cite id={Number(m[1])} page={m[2] ? Number(m[2]) : null} />;
    if (href && /^https?:/i.test(href)) {
      return (
        <a href={href} title="在内置浏览器里打开" onClick={(e) => { e.preventDefault(); openWeb(href); }}>
          {children}
        </a>
      );
    }
    return <>{children}</>;
  },
};

/** Answer text rendered as Markdown with math, citations and links. */
function Answer(props: { text: string }) {
  return (
    <div className="reply md">
      <Markdown remarkPlugins={[remarkGfm, remarkMath]} rehypePlugins={[rehypeKatex]} components={MD_COMPONENTS} urlTransform={(u) => u}>
        {prepare(props.text)}
      </Markdown>
    </div>
  );
}

function describe(ctx: AgentContext): string {
  if (ctx.view === "paper" && ctx.paper) return `在看第 ${ctx.paper.page} 页`;
  if (ctx.view === "web" && ctx.web_page) return `在看网页 ${ctx.web_page.title || ctx.web_page.url}`;
  if (ctx.search_query) return `搜索「${ctx.search_query}」时`;
  return "";
}

/** One conversation of the chat window (a small tab). `key` is local; `session` the stored id. */
type Conv = { key: string; session: string | null; backend: AgentBackend | null; title: string; turns: Turn[]; busy: boolean; loaded: boolean };
type ScopeTabs = { tabs: Conv[]; active: string };
/** What is kept per scope across launches. */
type SavedScope = { tabs: { session: string; backend: AgentBackend; title: string }[]; active: number };
const SCOPES_KEY = "agentTabs";
const SIZE_KEY = "chatSize";
const MIN_W = 300;
const MIN_H = 320;

let convSeq = 0;
const newConv = (): Conv => ({ key: `c${Date.now().toString(36)}${++convSeq}`, session: null, backend: null, title: "新对话", turns: [], busy: false, loaded: true });

/** Where the assistant is: a paper's own conversations, or the app-wide ones. */
export type AgentScope = { key: string; label: string | null };

function loadScope(scope: string): ScopeTabs {
  const saved = uiGet<Record<string, SavedScope>>(SCOPES_KEY)?.[scope];
  const tabs: Conv[] = (saved?.tabs ?? []).map((t) => ({ ...newConv(), session: t.session, backend: t.backend, title: t.title || "对话", loaded: false }));
  if (!tabs.length) tabs.push(newConv());
  const i = Math.min(Math.max(saved?.active ?? tabs.length - 1, 0), tabs.length - 1);
  return { tabs, active: tabs[i].key };
}

function saveScope(scope: string, st: ScopeTabs) {
  const all = { ...(uiGet<Record<string, SavedScope>>(SCOPES_KEY) ?? {}) };
  const kept = st.tabs.filter((t) => t.session);
  if (!kept.length) delete all[scope];
  else {
    const active = Math.max(0, kept.findIndex((t) => t.key === st.active));
    all[scope] = { tabs: kept.map((t) => ({ session: t.session!, backend: t.backend ?? "paperca", title: t.title })), active };
  }
  uiSet(SCOPES_KEY, all);
}

/** The chat window: a small, resizable box in the bottom-right corner. */
export function AgentPanel(props: { scope: AgentScope; model: string; context: () => AgentContext; onClose: () => void; hidden: boolean }) {
  const [prompt, setPrompt] = useState("");
  // Pictures waiting to be sent with the next message (pasted or dropped), and why one was refused.
  const [pics, setPics] = useState<Pic[]>([]);
  const [picError, setPicError] = useState<string | null>(null);
  const [dropping, setDropping] = useState(false);
  const [scopes, setScopes] = useState<Record<string, ScopeTabs>>({});
  const scope = props.scope.key;
  const st = scopes[scope];
  const conv = st?.tabs.find((t) => t.key === st.active) ?? null;
  const turns = conv?.turns ?? [];
  const busy = conv?.busy ?? false;
  const [closing, setClosing] = useState<string | null>(null);
  // A question's delete button asks once more (the first click arms it).
  const [arming, setArming] = useState<number | null>(null);
  const [delError, setDelError] = useState<string | null>(null);
  const [backend, setBackend] = useState<AgentBackend>(savedBackend);
  const [backends, setBackends] = useState<AgentBackendInfo[]>([]);
  const installed = Object.fromEntries(backends.map((b) => [b.id, b.available])) as Record<string, boolean>;
  const [size, setSize] = useState(() => uiGet<{ w: number; h: number }>(SIZE_KEY) ?? { w: 360, h: 500 });
  const box = useRef<HTMLElement>(null);
  const log = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const runs = useRef<Record<string, number>>({});

  const patchScope = (k: string, f: (s: ScopeTabs) => ScopeTabs, persist = false) =>
    setScopes((all) => {
      const next = f(all[k] ?? loadScope(k));
      if (persist) saveScope(k, next);
      return { ...all, [k]: next };
    });
  const patchConv = (k: string, ck: string, f: (c: Conv) => Conv, persist = false) =>
    patchScope(k, (s) => ({ ...s, tabs: s.tabs.map((t) => (t.key === ck ? f(t) : t)) }), persist);

  useEffect(() => {
    setArming(null);
    setDelError(null);
  }, [scope, st?.active]);
  useEffect(() => {
    if (arming === null) return;
    const t = setTimeout(() => setArming(null), 3000);
    return () => clearTimeout(t);
  }, [arming]);

  /** Take question `i` and its answer out of the conversation (and out of what is stored). */
  const deleteTurn = (i: number) => {
    const c = conv;
    const t = c?.turns[i];
    if (!c || !t || t.running) return;
    setArming(null);
    setDelError(null);
    const [k, ck] = [scope, c.key];
    const drop = () => patchConv(k, ck, (x) => ({ ...x, turns: x.turns.filter((_, j) => j !== i) }), true);
    // A turn that failed was never stored; the stored ones before it set its number.
    if (t.error !== null || !c.session) return drop();
    const n = c.turns.slice(0, i).filter((x) => x.error === null).length;
    api.agentDeleteTurn(c.session, n).then(drop, (e) => setDelError(errText(e)));
  };

  useEffect(() => {
    if (!scopes[scope]) setScopes((all) => (all[scope] ? all : { ...all, [scope]: loadScope(scope) }));
  }, [scope, scopes]);

  // A stored conversation is read back when its tab is first shown.
  useEffect(() => {
    if (!conv || conv.loaded || !conv.session) return;
    const [k, ck, sid] = [scope, conv.key, conv.session];
    patchConv(k, ck, (c) => ({ ...c, loaded: true }));
    api.agentHistory(sid).then(
      (h) => patchConv(k, ck, (c) => (c.turns.length ? c : { ...c, turns: fromHistory(h) })),
      () => patchConv(k, ck, (c) => ({ ...c, session: null, turns: [], title: "新对话" }), true),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope, conv?.key, conv?.loaded]);

  useEffect(() => {
    if (!props.hidden) input.current?.focus();
  }, [props.hidden, scope, st?.active]);
  const [, setEnabledTick] = useState(0);
  useEffect(() => {
    void api.agentBackends().then(setBackends, () => {});
    const on = () => {
      setEnabledTick((n) => n + 1);
      setBackend(savedBackend());
    };
    window.addEventListener(ENABLED_EVENT, on);
    return () => window.removeEventListener(ENABLED_EVENT, on);
  }, []);
  const answering = conv?.backend ?? backend;
  // The log sticks to its newest message: on opening, on another conversation, as a stored
  // one is read back and while an answer streams, until the user scrolls up to read.
  const stick = useRef(true);
  const toBottom = () => {
    const el = log.current;
    if (el) el.scrollTop = el.scrollHeight;
  };
  const onLogScroll = () => {
    const el = log.current;
    if (el && el.clientHeight > 0) stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
  };
  useLayoutEffect(() => {
    stick.current = true;
    toBottom();
  }, [props.hidden, scope, st?.active]);
  useLayoutEffect(() => {
    if (stick.current) toBottom();
  }, [turns]);
  // Formulas, code and the panel being shown change heights after the render.
  useEffect(() => {
    const el = log.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      if (stick.current) toBottom();
    });
    ro.observe(el);
    for (const c of Array.from(el.children)) ro.observe(c);
    return () => ro.disconnect();
  }, [turns]);
  // A web page makes room for the open chat (it cannot be covered): it needs the width.
  useEffect(() => {
    document.documentElement.style.setProperty("--chat-w", `${size.w}px`);
  }, [size.w]);

  const patchLast = (k: string, ck: string, f: (t: Turn) => Turn) =>
    patchConv(k, ck, (c) => ({ ...c, turns: c.turns.map((t, i) => (i === c.turns.length - 1 ? f(t) : t)) }));

  const onEvent = (k: string, ck: string, e: AgentEvent) =>
    patchLast(k, ck, (t) => {
      const items = [...t.items];
      const tail = items[items.length - 1];
      switch (e.kind) {
        case "reasoning":
        case "text":
          if (tail?.type === (e.kind === "text" ? "text" : "reasoning")) items[items.length - 1] = { ...tail, text: (tail as { text: string }).text + e.text } as Item;
          else items.push({ type: e.kind === "text" ? "text" : "reasoning", text: e.text });
          return { ...t, items };
        case "tool_start":
          items.push({ type: "tool", id: e.id, name: e.name, args: e.args ?? {}, summary: null, ok: null });
          return { ...t, items };
        case "tool_end":
          return { ...t, items: items.map((it) => (it.type === "tool" && it.id === e.id ? { ...it, summary: e.summary, ok: e.ok } : it)) };
        case "open_paper":
          void openWork(e.paper_id, e.page).catch(() => {});
          return t;
        case "done":
          return { ...t, running: false };
        case "error":
          return { ...t, running: false, error: e.message };
        default:
          return t;
      }
    });

  /** Shrink and queue pasted / dropped pictures, within the count and size a message may carry. */
  const addPics = async (files: File[]) => {
    setPicError(null);
    let have = pics.length;
    let total = pics.reduce((n, p) => n + p.bytes, 0);
    const added: Pic[] = [];
    for (const f of files) {
      if (have >= MAX_PICS) return setPicError(`一条消息最多 ${MAX_PICS} 张图片`), void setPics((p) => [...p, ...added]);
      try {
        const p = await preparePic(f);
        if (total + p.bytes > MAX_TOTAL_BYTES) {
          setPicError("图片合计太大了，去掉几张再加");
          break;
        }
        added.push(p);
        have++;
        total += p.bytes;
      } catch (e) {
        setPicError(errText(e));
      }
    }
    if (added.length) setPics((p) => [...p, ...added]);
  };
  // In the app Tauri hands over dropped files as paths (not HTML drop events); the library
  // search by image takes the ones dropped outside this box (Library.tsx).
  const addRef = useRef(addPics);
  addRef.current = addPics;
  useEffect(() => {
    if (isRemote) return;
    return listen<{ paths: string[]; position?: { x: number; y: number } }>("tauri://drag-drop", (p) => {
      if (!droppedInAssistant(p.position)) return;
      void (async () => {
        const files: File[] = [];
        for (const path of (p.paths ?? []).filter((x) => /\.(png|jpe?g|webp|gif)$/i.test(x))) {
          try {
            const bin = atob(await api.agentReadImage(path));
            const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
            const ext = path.split(".").pop()!.toLowerCase();
            files.push(new File([bytes], path, { type: `image/${ext === "jpg" ? "jpeg" : ext}` }));
          } catch (e) {
            setPicError(errText(e));
          }
        }
        if (files.length) void addRef.current(files);
      })();
    });
  }, []);

  const send = async () => {
    const q = prompt.trim();
    if ((!q && !pics.length) || busy || !conv) return;
    const sent = pics;
    setPics([]);
    setPicError(null);
    const [k, ck] = [scope, conv.key];
    const ctx = props.context();
    const id = (runs.current[ck] = (runs.current[ck] ?? 0) + 1);
    const live = () => runs.current[ck] === id;
    const b = answering;
    const shown = q || "（见图）";
    const title = conv.turns.length ? conv.title : shown.slice(0, 24);
    patchConv(k, ck, (c) => ({
      ...c,
      busy: true,
      title,
      turns: [...c.turns, { q: shown, pics: sent.map((p) => p.url), where: describe(ctx), items: [], running: true, usage: null, error: null }],
    }));
    setPrompt("");
    try {
      const sid = await api.agentSend(conv.session, q, ctx, b, sent.map((p) => ({ data: p.data })), (e) => live() && onEvent(k, ck, e));
      if (live()) patchConv(k, ck, (c) => ({ ...c, session: sid, backend: b }), true);
    } catch (e) {
      if (live()) patchLast(k, ck, (t) => ({ ...t, running: false, error: errText(e) }));
      // Refused before anything was answered (e.g. this model cannot see pictures): give the message back.
      if (live() && sent.length) {
        setPrompt((p) => p || q);
        setPics((p) => (p.length ? p : sent));
      }
    } finally {
      if (live()) {
        patchConv(k, ck, (c) => ({ ...c, busy: false }));
        patchLast(k, ck, (t) => ({ ...t, running: false }));
      }
    }
  };

  const stop = () => conv?.session && void api.agentCancel(conv.session).catch(() => {});
  const addTab = () => {
    const c = newConv();
    patchScope(scope, (s) => ({ tabs: [...s.tabs, c], active: c.key }), true);
    setClosing(null);
  };
  /** Closing a tab deletes its conversation (after the user confirmed). */
  const removeTab = (ck: string) => {
    const c = st?.tabs.find((t) => t.key === ck);
    if (c?.session) void api.agentDelete(c.session).catch(() => {});
    runs.current[ck] = (runs.current[ck] ?? 0) + 1;
    patchScope(
      scope,
      (s) => {
        const i = s.tabs.findIndex((t) => t.key === ck);
        const tabs = s.tabs.filter((t) => t.key !== ck);
        if (!tabs.length) tabs.push(newConv());
        const active = s.active === ck ? tabs[Math.min(i, tabs.length - 1)].key : s.active;
        return { tabs, active };
      },
      true,
    );
    setClosing(null);
  };

  // Drag the top-left corner (or the top / left edge) to resize; the box stays anchored bottom-right.
  const startResize = (e: React.PointerEvent, dx: boolean, dy: boolean) => {
    e.preventDefault();
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    const [x0, y0, w0, h0] = [e.clientX, e.clientY, size.w, size.h];
    const parent = box.current?.parentElement;
    const maxW = (parent?.clientWidth ?? 1200) - 32;
    const maxH = (parent?.clientHeight ?? 800) - 32;
    document.body.classList.add("resizing");
    window.dispatchEvent(new CustomEvent(RESIZING, { detail: true }));
    let last = size;
    const move = (ev: PointerEvent) => {
      last = {
        w: dx ? Math.round(Math.min(maxW, Math.max(MIN_W, w0 - (ev.clientX - x0)))) : w0,
        h: dy ? Math.round(Math.min(maxH, Math.max(MIN_H, h0 - (ev.clientY - y0)))) : h0,
      };
      setSize(last);
    };
    const up = () => {
      document.body.classList.remove("resizing");
      window.dispatchEvent(new CustomEvent(RESIZING, { detail: false }));
      uiSet(SIZE_KEY, last);
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  };

  return (
    <aside ref={box} className="agent floating" aria-label="助手" hidden={props.hidden} style={{ width: size.w, height: size.h }}>
      <div className="chat-grip chat-grip-left" onPointerDown={(e) => startResize(e, true, false)} aria-hidden />
      <div className="chat-grip chat-grip-top" onPointerDown={(e) => startResize(e, false, true)} aria-hidden />
      <div className="chat-grip chat-grip-corner" onPointerDown={(e) => startResize(e, true, true)} aria-hidden />
      <header className="chat-tabs" role="tablist" aria-label="对话">
        <div className="chat-tab-row">
          {st?.tabs.map((t) =>
            closing === t.key ? (
              <span key={t.key} className="chat-tab confirm">
                删除这个对话？
                <button className="link small danger" onClick={() => removeTab(t.key)}>删除</button>
                <button className="link small" onClick={() => setClosing(null)}>取消</button>
              </span>
            ) : (
              <span key={t.key} className={`chat-tab${t.key === st.active ? " on" : ""}`}>
                <button role="tab" aria-selected={t.key === st.active} className="chat-tab-name" title={t.title} onClick={() => patchScope(scope, (s) => ({ ...s, active: t.key }), true)}>
                  {t.busy && <i className="chat-dot" aria-label="正在回答" />}
                  {t.title}
                </button>
                <button className="chat-tab-x" title="关闭（删除这个对话）" aria-label="关闭这个对话" onClick={() => (t.session || t.turns.length ? setClosing(t.key) : removeTab(t.key))}>
                  <svg viewBox="0 0 16 16" aria-hidden><path d="M5 5l6 6M11 5l-6 6" /></svg>
                </button>
              </span>
            ),
          )}
          <button className="chat-tab-add" onClick={addTab} title="新对话" aria-label="新对话">
            <svg viewBox="0 0 16 16" aria-hidden><path d="M8 3.5v9M3.5 8h9" /></svg>
          </button>
        </div>
        <button className="chat-min" onClick={props.onClose} title="收起" aria-label="收起助手">
          <svg viewBox="0 0 16 16" aria-hidden><path d="M4 8h8" /></svg>
        </button>
      </header>
      <div ref={log} className="agent-log" onScroll={onLogScroll}>
        {turns.length === 0 ? (
          <div className="agent-empty">
            <label className="chat-who small">
              {props.scope.label ? "这篇论文的对话，" : ""}由
              <select value={answering} onChange={(e) => { const b = e.target.value as AgentBackend; setBackend(b); uiSet(BACKEND_KEY, b); }}>
                <option value="paperca">Paperca（{props.model}）</option>
                {(["codex", "grok"] as const).filter((b) => installed[b] !== false && agentEnabled(b)).map((b) => (
                  <option key={b} value={b}>{BACKEND_NAME[b]}</option>
                ))}
              </select>
              回答
            </label>
          </div>
        ) : (
          turns.map((t, i) => (
            <div key={i} className="turn">
              <div className="ask-row">
                {!busy && (
                  <button
                    className={arming === i ? "turn-del armed" : "turn-del"}
                    onClick={() => (arming === i ? deleteTurn(i) : setArming(i))}
                    title={answering === "paperca" ? "删除这条提问和它的回答" : `删除这条提问和它的回答（只从 Paperca 的记录里删，${BACKEND_NAME[answering]} 自己的对话里还记得）`}
                    aria-label="删除这条"
                  >
                    {arming === i ? "确认删除" : <svg viewBox="0 0 16 16" aria-hidden><path d="M3.5 4.5h9M6.5 4.5V3h3v1.5M5 4.5l.6 8.5h4.8l.6-8.5" /></svg>}
                  </button>
                )}
                <div className="ask">
                  <Thumbs urls={t.pics} names={t.picNames} />
                  {t.q && <p>{t.q}</p>}
                </div>
              </div>
              {t.items.map((it, j) =>
                it.type === "text" ? (
                  <Answer key={j} text={it.text} />
                ) : it.type === "reasoning" ? (
                  <details key={j} className="thinking" open={t.running && j === t.items.length - 1}>
                    <summary className="muted small">思考</summary>
                    <p className="reasoning">{it.text}</p>
                  </details>
                ) : (
                  <ul key={j} className="tools"><ToolLine item={it} /></ul>
                ),
              )}
              {t.running && !t.items.length && <p className="faint small" aria-busy>正在想…</p>}
              {t.error && <p className="error small">{t.error}</p>}
            </div>
          ))
        )}
        {delError && <p className="error small">删除失败：{delError}</p>}
      </div>
      <div
        className={`chat-input${dropping ? " dropping" : ""}`}
        onDragOver={(e) => isRemote && dragHasFiles(e) && (e.preventDefault(), setDropping(true))}
        onDragLeave={() => setDropping(false)}
        onDrop={(e) => {
          if (!isRemote) return;
          setDropping(false);
          const files = imageFiles(e.dataTransfer.files);
          if (!files.length) return;
          e.preventDefault();
          void addPics(files);
        }}
      >
        {(pics.length > 0 || picError) && (
          <div className="pic-strip">
            {pics.map((p) => (
              <span key={p.id} className="pic-chip">
                <img src={p.url} alt="待发送的图片" />
                <button className="pic-x" title="去掉这张图片" aria-label="去掉这张图片" onClick={() => setPics((all) => all.filter((x) => x.id !== p.id))}>
                  <svg viewBox="0 0 16 16" aria-hidden><path d="M5 5l6 6M11 5l-6 6" /></svg>
                </button>
              </span>
            ))}
            {picError && <span className="error small">{picError}</span>}
          </div>
        )}
        <textarea
          ref={input}
          rows={2}
          value={prompt}
          placeholder={busy ? "正在回答…" : `问点什么（回车发送，${MOD}回车换行）`}
          onChange={(e) => setPrompt(e.target.value)}
          onPaste={(e) => {
            const files = imageFiles(e.clipboardData.items);
            if (!files.length) return;
            e.preventDefault();
            void addPics(files);
          }}
          onKeyDown={(e) => {
            // Enter sends; ⌘/Ctrl/Shift+Enter is a new line; Enter that confirms an IME word is neither.
            if (e.key !== "Enter" || e.nativeEvent.isComposing || e.keyCode === 229) return;
            if (e.metaKey || e.ctrlKey || e.shiftKey) {
              e.preventDefault();
              const el = e.currentTarget;
              const at = el.selectionStart;
              const next = prompt.slice(0, at) + "\n" + prompt.slice(el.selectionEnd);
              setPrompt(next);
              requestAnimationFrame(() => el.setSelectionRange(at + 1, at + 1));
              return;
            }
            e.preventDefault();
            void send();
          }}
        />
        {busy && (
          <button className="chat-stop" onClick={stop} title="停止" aria-label="停止回答">
            <svg viewBox="0 0 16 16" aria-hidden><rect x="4.5" y="4.5" width="7" height="7" rx="1" /></svg>
          </button>
        )}
      </div>
    </aside>
  );
}

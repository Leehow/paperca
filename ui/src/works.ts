// Work detail cache shared by the detail panel and the list's Enter-to-open.

import { api, type WorkDetail } from "./api";
import { isRemote } from "./remote";
import { uiGet, uiSet } from "./uistate";

const cache = new Map<number, Promise<WorkDetail>>();

export function getWork(id: number): Promise<WorkDetail> {
  let p = cache.get(id);
  if (!p) {
    p = api.getWork(id);
    p.catch(() => cache.delete(id));
    cache.set(id, p);
  }
  return p;
}

/** Drop cached details after the library changed so the next read is fresh. */
export const forgetWorks = () => cache.clear();

/** The files of a work that can be read in-app: present ones, one per distinct content. */
export function readableFiles(w: WorkDetail) {
  const seen = new Set<string>();
  return w.files.filter((f) => f.present && !seen.has(f.sha256) && !!seen.add(f.sha256));
}

// ── Tabs: the library home tab, then open papers, web pages and the assistant (a tiny external store) ──

/** One open PDF. `page`/`nonce` ask the tab to jump; the tab keeps its own scroll position otherwise. */
export type ReaderTab = { kind: "paper"; key: string; id: number; sha: string; page: number | null; nonce: number };
/** A page in the built-in browser. `url` is where it was opened (the page itself may have moved on). */
export type WebTab = { kind: "web"; key: string; url: string; nonce: number };
/** The assistant, moved from the side panel into a tab of its own. */
export type AssistantTab = { kind: "assistant"; key: "assistant" };
/** An unresolved file, opened by its sha256. The title is the file name. */
export type FileTab = { kind: "file"; key: string; sha: string; name: string; path: string; page: number | null; nonce: number };
export type Tab = ReaderTab | WebTab | AssistantTab | FileTab;

/** Open papers, web pages, files and the assistant. The library home tab is not one of these. */
const MAX_TABS = 10;
/** Least recently activated first. Not saved: a restart treats the saved order as the history, active last. */
let activated: string[] = [];
/** `active === null` is the library home tab. */
export type ReaderState = { tabs: Tab[]; active: string | null };

export const paperTabs = (r: ReaderState) => r.tabs.filter((t): t is ReaderTab => t.kind === "paper");

let nonce = 0;
const listeners = new Set<() => void>();
const setReader = (r: ReaderState) => {
  reader = r;
  saveTabs();
  listeners.forEach((l) => l());
};

// ── The open tabs survive a restart (kept with the window state, see uistate.ts): papers at the page they were
// at, web pages at the address they had reached, the assistant tab. ──

const TABS_KEY = "tabs";
const webUrls = new Map<string, string>();
let saveTimer: ReturnType<typeof setTimeout> | null = null;

function saveTabs() {
  if (saveTimer) return;
  saveTimer = setTimeout(() => {
    saveTimer = null;
    const tabs = reader.tabs.map((t) =>
      t.kind === "paper" || t.kind === "file"
        ? { ...t, page: pages.get(t.key)?.page ?? t.page }
        : t.kind === "web"
          ? { ...t, url: webUrls.get(t.key) ?? t.url }
          : t,
    );
    uiSet(TABS_KEY, { tabs, active: reader.active });
  }, 500);
}

/** Where a browser tab's page is now (kept for the next launch). */
export function rememberWebUrl(key: string, url: string) {
  webUrls.set(key, url);
  saveTabs();
}

function asTab(t: unknown): Tab | null {
  if (!t || typeof t !== "object") return null;
  // The four tab kinds share no field types, so this is a loose read of saved JSON, not their intersection.
  const x = t as {
    kind?: string;
    key?: unknown;
    id?: unknown;
    sha?: unknown;
    url?: unknown;
    name?: unknown;
    path?: unknown;
    page?: unknown;
  };
  if (x.kind === "assistant" && x.key === "assistant") return { kind: "assistant", key: "assistant" };
  if (x.kind === "paper" && typeof x.key === "string" && typeof x.id === "number" && typeof x.sha === "string") {
    return { kind: "paper", key: x.key, id: x.id, sha: x.sha, page: typeof x.page === "number" ? x.page : null, nonce: 0 };
  }
  if (x.kind === "web" && typeof x.key === "string" && typeof x.url === "string") {
    return { kind: "web", key: x.key, url: x.url, nonce: 0 };
  }
  if (x.kind === "file" && typeof x.key === "string" && typeof x.sha === "string") {
    const name = typeof x.name === "string" && x.name ? x.name : x.sha;
    return { kind: "file", key: x.key, sha: x.sha, name, path: typeof x.path === "string" ? x.path : "", page: typeof x.page === "number" ? x.page : null, nonce: 0 };
  }
  return null;
}

/** Saved tabs can predate the cap. Drop the oldest, leaving the one that was in front. */
function trimToMax(tabs: Tab[], active: string | null): Tab[] {
  const next = tabs.slice();
  while (next.length > MAX_TABS) {
    const i = next.findIndex((t) => t.key !== active);
    if (i < 0) break;
    next.splice(i, 1);
  }
  return next;
}

function loadTabs(): ReaderState {
  try {
    const r = uiGet<ReaderState>(TABS_KEY);
    if (!r || !Array.isArray(r.tabs)) return { tabs: [], active: null };
    const parsed = r.tabs.map(asTab).filter((t): t is Tab => t !== null && t.kind !== "assistant").map((t) => (t.kind === "assistant" ? t : { ...t, nonce: ++nonce }));
    const active = parsed.some((t) => t.key === r.active) ? r.active : null;
    const tabs = trimToMax(parsed, active);
    activated = tabs.map((t) => t.key);
    if (active) remember(active);
    return { tabs, active };
  } catch {
    return { tabs: [], active: null };
  }
}

function remember(key: string) {
  activated = activated.filter((k) => k !== key);
  activated.push(key);
}

/** Close the least recently activated tab until `tabs` has room. `keep` is the one being opened. */
function dropLeastRecent(tabs: Tab[], keep: string): Tab[] {
  const next = tabs.slice();
  while (next.length > MAX_TABS) {
    const victim = activated.find((k) => k !== keep && next.some((t) => t.key === k)) ?? next.find((t) => t.key !== keep)?.key;
    if (!victim) break;
    next.splice(next.findIndex((t) => t.key === victim), 1);
    pages.delete(victim);
    webUrls.delete(victim);
    activated = activated.filter((k) => k !== victim);
  }
  return next;
}

/** Add `tab` (or replace the one with its key) and bring it to the front. A new tab past the cap closes another. */
function placeTab(tab: Tab, insertAt: number) {
  const exists = reader.tabs.some((t) => t.key === tab.key);
  let tabs = exists
    ? reader.tabs.map((t) => (t.key === tab.key ? tab : t))
    : [...reader.tabs.slice(0, insertAt), tab, ...reader.tabs.slice(insertAt)];
  if (!exists) tabs = dropLeastRecent(tabs, tab.key);
  remember(tab.key);
  const live = new Set(tabs.map((t) => t.key));
  activated = activated.filter((k) => live.has(k));
  setReader({ tabs, active: tab.key });
}

let reader: ReaderState = { tabs: [], active: null };
let loaded = false;
/** The saved tabs, once the window state is loaded (before the first render). */
export function restoreTabs() {
  if (loaded) return;
  loaded = true;
  reader = loadTabs();
}
export const subscribeReader = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};
export const readerState = () => reader;
/** A paper tab is in front (the home tab is not). */
export const readerShown = () => reader.active !== null;
export const goHome = () => setReader({ ...reader, active: null });
export const activateTab = (key: string | null) => {
  if (key) remember(key);
  setReader({ ...reader, active: key });
};

export function closeTab(key: string) {
  const i = reader.tabs.findIndex((t) => t.key === key);
  if (i < 0) return;
  const tabs = reader.tabs.filter((t) => t.key !== key);
  const active = reader.active !== key ? reader.active : (tabs[Math.min(i, tabs.length - 1)]?.key ?? null);
  pages.delete(key);
  webUrls.delete(key);
  activated = activated.filter((k) => k !== key);
  if (active) remember(active);
  setReader({ tabs, active });
}

/** The same work in the same tab: switching between its files replaces the tab's file. */
export function switchTabFile(key: string, sha: string) {
  setReader({ ...reader, tabs: reader.tabs.map((t) => (t.key === key && t.kind === "paper" ? { ...t, sha, page: null, nonce: ++nonce } : t)) });
}

/** The work's page on the web, from its identifiers (publisher via DOI first). */
export function webPage(w: Pick<WorkDetail, "doi" | "arxiv_id" | "pmid" | "pmcid" | "published_version_doi">): string | null {
  const doi = w.published_version_doi ?? w.doi;
  if (doi) return `https://doi.org/${doi}`;
  if (w.arxiv_id) return `https://arxiv.org/abs/${w.arxiv_id}`;
  if (w.pmcid) return `https://pmc.ncbi.nlm.nih.gov/articles/${w.pmcid}/`;
  if (w.pmid) return `https://pubmed.ncbi.nlm.nih.gov/${w.pmid}/`;
  return null;
}

let webSeq = 0;
/** Open `url` in a new browser tab (next to `after`, when given) and bring it to the front. */
export function openWeb(url: string, after?: string) {
  // The browser build has no built-in browser: the user's own browser opens it.
  if (isRemote) return void (url && window.open(url, "_blank", "noopener,noreferrer"));
  const tab: WebTab = { kind: "web", key: `b${Date.now().toString(36)}${++webSeq}`, url, nonce: ++nonce };
  const i = after ? reader.tabs.findIndex((t) => t.key === after) : -1;
  placeTab(tab, i < 0 ? reader.tabs.length : i + 1);
}

/** Load another address in an open browser tab. */
export function navigateWeb(key: string, url: string) {
  setReader({ ...reader, tabs: reader.tabs.map((t) => (t.key === key && t.kind === "web" ? { ...t, url, nonce: ++nonce } : t)) });
}

/** The assistant as a tab (`true`) or back in the side panel. */
export function assistantInTab(on: boolean) {
  const has = reader.tabs.some((t) => t.kind === "assistant");
  if (on && !has) placeTab({ kind: "assistant", key: "assistant" }, reader.tabs.length);
  else if (on) activateTab("assistant");
  else if (has) closeTab("assistant");
}

// Where each tab is (page / page count). Read when the assistant is asked, so not a subscription.
const pages = new Map<string, { page: number; pages: number }>();
export const setTabPage = (key: string, page: number, count: number) => {
  pages.set(key, { page, pages: count });
  saveTabs();
};
export const tabPage = (key: string) => pages.get(key) ?? null;

/**
 * Open a work in a tab, optionally at a 1-based page (agent citations use this). A work
 * already open is brought to the front. Throws a readable message when no file of the work
 * is on disk.
 */
export async function openWork(id: number, page?: number | null, sha?: string): Promise<void> {
  const files = readableFiles(await getWork(id));
  const file = files.find((f) => f.sha256 === sha) ?? files[0];
  if (!file) throw "这篇论文的文件都已不在原位置，重新扫描后再试";
  const jump = page && page > 0 ? Math.floor(page) : null;
  const key = `w${id}`;
  const open = paperTabs(reader).find((t) => t.key === key);
  const tab: ReaderTab = {
    kind: "paper",
    key,
    id,
    sha: sha || !open ? file.sha256 : open.sha,
    page: jump,
    nonce: open && !jump && (!sha || sha === open.sha) ? open.nonce : ++nonce,
  };
  placeTab(tab, reader.tabs.length);
}

/** Open an unresolved file in a reader tab. The same file comes back to the front. */
export function openFile(sha: string, name: string, path: string) {
  const key = `f${sha}`;
  const open = reader.tabs.find((t): t is FileTab => t.kind === "file" && t.key === key);
  const tab: FileTab = {
    kind: "file",
    key,
    sha,
    name: name || open?.name || sha,
    path: path || open?.path || "",
    page: open?.page ?? null,
    nonce: open ? open.nonce : ++nonce,
  };
  placeTab(tab, reader.tabs.length);
}

/** Open the first present file of a work with the system's default app. */
export async function openWorkExternally(id: number): Promise<void> {
  const f = readableFiles(await getWork(id))[0];
  if (!f) throw "这篇论文的文件都已不在原位置，重新扫描后再试";
  await api.openPath(f.path);
}

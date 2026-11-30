import { isRemote, remoteCall, remoteListen } from "./remote";

// Typed wrapper over the Tauri global (`withGlobalTauri`). Mirrors src-tauri/src/commands.rs
// and the M1 contract in docs/m1-ipc.md. Without Tauri (plain `vite` in a browser) calls go to ./mock.

export type Role = "agent" | "bulk" | "local";
export type InboxMode = "confirm" | "auto" | "off";

export interface ModelChoice {
  provider_id: string;
  model: string;
}

export interface OnboardingState {
  completed: boolean;
  roles: Record<Role, ModelChoice | null>;
  library_root: string | null;
  scan_roots: string[];
  inbox_mode: InboxMode;
  inbox_check_interval_minutes: number;
  providers_with_saved_key: string[];
  home_dir: string;
}

export interface Provider {
  id: string;
  name: string;
  key_hint: string | null;
  requires_key: boolean;
  /** Added by the user in the settings (兼容 OpenAI 的供应商), not built in. */
  custom?: boolean;
}

/** A user-added OpenAI-compatible provider (never its key). */
export interface CustomProvider {
  id: string;
  name: string;
  base_url: string;
  requires_key: boolean;
  image_input: "yes" | "no" | "unknown";
  models: string[];
  has_key: boolean;
}

/** What the add / edit form sends; a blank `api_key` keeps the saved one. */
export interface CustomProviderInput {
  id: string | null;
  name: string;
  base_url: string;
  requires_key: boolean;
  image_input: CustomProvider["image_input"];
  models: string[];
  api_key: string | null;
}

export interface ModelEntry {
  id: string;
  context_window: number | null;
}

export interface TestResult {
  ok: boolean;
  latency_ms: number;
  error: string | null;
}

/** A box translated in the reader, kept with the file. `region` is [l, t, r, b] fractions of the page. */
export interface Translation {
  id: number;
  page: number;
  region: [number, number, number, number];
  source: string;
  text: string;
  model: string | null;
  at: number;
}

export type ChatMsg =
  | { kind: "text"; text: string }
  | { kind: "reasoning"; text: string }
  | { kind: "done"; tokens_in: number; tokens_out: number };

// ── Agent (M4 IPC contract, docs/m4-agent.md) ──

/** What the user is looking at when they send a message. */
export type AgentContext = {
  view: "library" | "paper" | "web";
  paper: { paper_id: number; title: string; page: number; page_count: number } | null;
  selected_paper_id: number | null;
  search_query: string | null;
  open_tabs: { paper_id: number; title: string }[];
  /** The page in front of the built-in browser (the assistant reads it with read_web_page). */
  web_page?: { url: string; title: string } | null;
};

export type AgentEvent =
  | { kind: "step"; n: number }
  | { kind: "reasoning"; text: string }
  | { kind: "text"; text: string }
  | { kind: "tool_start"; id: string; name: string; args: Record<string, unknown> }
  | { kind: "tool_end"; id: string; ok: boolean; summary: string }
  | { kind: "open_paper"; paper_id: number; page: number | null }
  | { kind: "done"; steps: number; tokens_in: number; tokens_out: number; cancelled: boolean }
  | { kind: "error"; message: string };

// ── Library (M1 IPC contract, docs/m1-ipc.md) ──

export interface WorkSummary {
  id: number;
  title: string;
  first_author: string | null;
  author_count: number;
  year: number | null;
  venue: string | null;
  doi: string | null;
  has_abstract: boolean;
  added_at: number;
  file_count: number;
  /** `journal-article`, `book`, `book-chapter`, `thesis`, …; null when unknown. */
  work_type: string | null;
  /** Publisher (books). */
  publisher: string | null;
}

export interface WorkFile {
  path: string;
  present: boolean;
  size: number;
  sha256: string;
}

export interface WorkDetail extends WorkSummary {
  authors: { display: string; orcid: string | null }[];
  abstract_text: string | null;
  volume: string | null;
  issue: string | null;
  pages: string | null;
  arxiv_id: string | null;
  pmid: string | null;
  pmcid: string | null;
  oa_url: string | null;
  cited_by_count: number | null;
  published_version_doi: string | null;
  /** Books: ISBN-13s and the series. */
  isbns: string[];
  series: string | null;
  verified: boolean;
  files: WorkFile[];
  provenance: { field: string; source: string; confidence: number | null }[];
}

export interface Page<T> {
  total: number;
  items: T[];
}

/** A place to read or download an online hit (`open` = readable without a subscription). */
export interface OnlineLink {
  kind: "pdf" | "page";
  url: string;
  via: string;
  open: boolean;
}

/** One hit of the online literature search; `in_library` is the library's work with the same DOI. */
export interface OnlineHit {
  title: string;
  authors: string[];
  year: number | null;
  venue: string | null;
  doi: string | null;
  cited_by: number | null;
  sources: string[];
  links: OnlineLink[];
  in_library: number | null;
  best: OnlineLink | null;
}

export interface OnlineResult {
  hits: OnlineHit[];
  /** `[source, hits]` in the order asked. */
  counts: [string, number][];
  /** `[source, why]` for sources that could not answer. */
  errors: [string, string][];
}

/** Snippets are HTML-escaped by the backend except for <mark>…</mark> (contract guarantee). */
export interface SearchHit {
  work: WorkSummary;
  score: number;
  title_snippet: string | null;
  body_snippet: string | null;
}

/** Knowledge graph (DESIGN §9). */
export interface Topic {
  id: number;
  name: string;
  description: string | null;
  size: number;
}

export interface Concept {
  id: number;
  name: string;
  kind: string | null;
  works: number;
}

export interface GraphNode {
  work: WorkSummary;
  topic_id: number | null;
  depth: number;
}

export interface GraphEdge {
  src: number;
  dst: number;
  /** cites: src cites dst. */
  kind: "cites" | "similar";
  weight: number;
}

export interface Subgraph {
  nodes: GraphNode[];
  edges: GraphEdge[];
}

export interface PaperCard {
  question?: string | null;
  approach?: string | null;
  materials?: string | null;
  findings?: string[];
}

export interface WorkGraph {
  cites: WorkSummary[];
  cited_by: WorkSummary[];
  concepts: Concept[];
  topic: Topic | null;
  card: PaperCard | null;
}

/** A stored assistant conversation. */
export interface AgentSessionInfo {
  id: string;
  title: string;
  at: number;
  /** Who answers it; absent for our own assistant. */
  backend?: AgentBackend;
}

/** A box in the window, in CSS pixels. */
export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** A browser tab's page started or finished loading. */
export interface BrowserPage {
  key: string;
  url: string;
  loading: boolean;
  /** Sent once the page has loaded. */
  title?: string;
}

/** What happened to a download in the built-in browser. PDFs go into the library. */
/** How far a browser download's import is. */
export type ImportStep = { step: "waiting" } | { step: "reading"; stage: Stage; done: number; total: number } | { step: "filing" };

export type BrowserDownload =
  | { state: "started"; key: string; name: string }
  | { state: "working"; key: string; name: string; step: ImportStep }
  | {
      state: "imported";
      key: string;
      name: string;
      result:
        | { outcome: "added"; work_id: number; title: string; path: string }
        | { outcome: "already_there"; work_id: number; title: string }
        | { outcome: "not_recognized"; path: string };
    }
  | { state: "saved"; key: string; name: string; path: string }
  | { state: "failed"; key: string; name: string; error: string };

/** Who answers: our own agent, or an external agent's command line tool (read-only). */
export type AgentBackend = "paperca" | "codex" | "grok";

/** An external agent: its command line tool found; our skill and MCP server in the user's own setup. */
export interface AgentBackendInfo {
  id: AgentBackend;
  available: boolean;
  installed: boolean;
}

/** A Codex / Grok command line tool on this Mac. */
export interface CliInfo {
  id: "codex" | "grok";
  path: string | null;
  version: string | null;
}

/** A model Codex / Grok can answer with. */
export interface CliModel {
  id: string;
  name: string;
  description: string | null;
  default: boolean;
  /** Reasoning efforts it takes, lightest first. */
  efforts: string[];
  default_effort: string | null;
}

/** The model and effort chosen for Codex / Grok; null: the tool's own default. */
export interface AgentChoice {
  model: string | null;
  effort: string | null;
}

export interface CliLatest {
  latest: string | null;
  up_to_date: boolean | null;
  error: string | null;
}

/** One past exchange of a stored conversation. */
export interface AgentHistoryTurn {
  q: string;
  /** File names of the pictures sent with the question (`api.agentImage`). */
  images?: string[];
  items: ({ type: "text"; text: string } | { type: "tool"; id: string; name: string; args: Record<string, unknown> })[];
}

/** Downloads organizer (DESIGN §6.7): what it proposes for one PDF in ~/Downloads. */
export interface OrganizeItem {
  path: string;
  file_name: string;
  size: number;
  work: WorkSummary;
  /** move: into the library; trash: the library already has these bytes. */
  action: "move" | "trash";
  to_path: string | null;
  library_copy: string | null;
  /** The record was checked against this PDF. */
  verified: boolean;
}

export type FolderChoice = "each" | "ignore";

/** A subfolder of ~/Downloads with recognised papers; `choice` null = not decided yet. */
export interface OrganizeFolder {
  path: string;
  name: string;
  choice: FolderChoice | null;
  papers: number;
  pdfs: number;
}

export interface OrganizePlan {
  folder: string;
  library_root: string | null;
  items: OrganizeItem[];
  unrecognized: number;
  settling: number;
  folders: OrganizeFolder[];
}

export interface OrganizedMove {
  move_id: number;
  kind: "move" | "trash";
  from_path: string;
  to_path: string;
  at: number;
}

export interface OrganizeResult {
  done: OrganizedMove[];
  failed: { path: string; error: string }[];
}

/** A paper the bulk model judged to fit a sentence (`find_papers`, Enter in the search box). */
export interface FoundPaper {
  work: WorkSummary;
  /** One line in Chinese: why it fits. */
  why: string;
  /** The page the semantic search matched best (open it there), if any. */
  page: number | null;
}

export interface FindResult {
  /** Best first; empty when nothing fits. */
  items: FoundPaper[];
  /** The keyword queries that were run. */
  queries: string[];
  /** How many candidates the model read. */
  candidates: number;
}

/** How a verdict was reached: an identifier in the name/origin, the first page, the file name only, or the bulk LLM (stage `extract`). */
export type DecidedBy = "identifier" | "head" | "name" | "llm";

/** Groups of the unresolved list, in display order. */
export type UnresolvedGroup = "likely" | "unsure" | "not_paper" | "supplement";

export interface UnresolvedPdf {
  sha256: string;
  path: string;
  page_count: number | null;
  text_quality: "good" | "poor" | "empty" | null;
  pdf_title: string | null;
  reason: string;
  /** The local model's document type (e.g. "journal_article", "supplementary_material"). */
  doc_type: string | null;
  /** null until the classify stage has judged the file. */
  label: IcloudLabel | null;
  p_paper: number | null;
  confidence: number | null;
  decided_by: DecidedBy | null;
  /** The user's call (`paper` | `book`) while the file is still in this list. */
  user_verdict: "paper" | "book" | "not_paper" | null;
  /** `accepted` | `rejected` | `not_paper`, once extraction has written one. */
  extract_outcome: string | null;
  extract_reason: string | null;
  /** `pending` | `resolved` | `unresolved` | `failed` | `skipped`. */
  meta_state: string;
}

/** One file's user verdict, shared by the unresolved row and the plain-file reader. */
export interface FileVerdict {
  sha256: string;
  path: string | null;
  name: string;
  verdict: "paper" | "book" | "not_paper" | null;
  work_id: number | null;
  extract_outcome: string | null;
  extract_reason: string | null;
  meta_state: string;
  text_quality: "good" | "poor" | "empty" | null;
  /** A one-file pipeline run was started. */
  started: boolean;
}

export interface DupGroup {
  sha256: string;
  size: number;
  paths: string[];
}

/** One kind of thing in the data directory. */
export interface StorageItem {
  id: "models" | "web-cache" | "parsed" | "figures" | "index" | "db" | "backups";
  bytes: number;
}

/** One stored picture of a paper: its page, and the size of the large (`w` x `h`) and small (`sw` x `sh`) file. */
export interface FigureMeta {
  n: number;
  page: number;
  w: number;
  h: number;
  sw: number;
  sh: number;
}

/** The pictures kept for a work, cut from the file `sha256` of it once it was opened. */
export interface WorkFigures {
  work_id: number;
  sha256: string;
  figures: FigureMeta[];
}

/** What emptying the web cache removed. */
export interface Evicted {
  entries: number;
  bytes: number;
}

export interface LibraryStats {
  papers: number;
  unresolved: number;
  pdfs_seen: number;
  dataless_skipped: number;
  /** Of `papers`: books and book chapters. */
  books: number;
  /** Files in ~/Downloads the organizer has a proposal for. */
  organize_pending: number;
  duplicate_groups: number;
  wasted_bytes: number;
  last_scan_at: number | null;
  running: boolean;
  /** What the running run last reported, and when (unix ms); `null` when idle. */
  activity: (Progress & { updated_at: number }) | null;
  /** Desktop/Documents/Downloads that macOS privacy settings keep the app from reading. */
  blocked_folders: string[];
}

export type Stage = "discover" | "hash" | "inspect" | "ocr" | "front" | "metadata" | "classify" | "extract" | "index" | "embed" | "graph" | "fields" | "done" | "error";

/** Discipline and sub-field of one work. Absent from `workFields` until the model has classified it. */
export interface WorkField {
  work_id: number;
  discipline: string;
  subfield: string;
}

export interface Progress {
  stage: Stage;
  done: number;
  total: number;
  message: string | null;
}

// ── iCloud placeholders ──

export type IcloudLabel = "paper" | "not_paper" | "unsure";

export interface IcloudItem {
  path: string;
  /** Parent folder, home shown as ~. */
  folder: string;
  size: number;
  verdict: IcloudVerdict | null;
  /** Record found for the file's identifier before any download; never checked against the PDF. */
  resolved: IcloudResolved | null;
  selected_default: boolean;
}

export interface IcloudVerdict {
  label: IcloudLabel;
  p_paper: number;
  confidence: number | null;
  /** "identifier" or "name" for placeholders (nothing has been opened). */
  decided_by: DecidedBy | null;
  /** Looks like supplementary material of a paper (label is then "not_paper"). */
  supplementary: boolean;
}

export interface IcloudResolved {
  title: string;
  doi: string | null;
  year: number | null;
  first_author: string | null;
  verified: false;
}

export interface IcloudListing {
  items: IcloudItem[];
  total_bytes: number;
}

export type IcloudStage = "download" | "hash" | "inspect" | "ocr" | "front" | "metadata" | "classify" | "extract" | "copy" | "index" | "done" | "error";

export interface IcloudProgress {
  done: number;
  total: number;
  bytes_done: number;
  bytes_total: number;
  /** File name being worked on; the error message when stage is "error". */
  current: string | null;
  stage: IcloudStage;
}

export interface IcloudSummary {
  requested: number;
  downloaded: number;
  papers: number;
  copied: number;
  already_in_library: number;
  cancelled: boolean;
  library_root: string;
  failures: { path: string; error: string }[];
}

export type SortKey = "added_desc" | "year_desc" | "title_asc";

// ── Transport: the Tauri global in the app; over the relay in the browser build
// (`--mode remote`, ./remote.ts); otherwise the in-browser mock (dev only) ──

interface TauriChannel<T> {
  onmessage: (msg: T) => void;
}

interface TauriGlobal {
  core: {
    invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
    Channel: new <T>() => TauriChannel<T>;
  };
  event: {
    listen<T>(event: string, handler: (e: { payload: T }) => void): Promise<() => void>;
  };
}

const tauri = () => (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__ ?? null;

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (isRemote) return remoteCall<T>(cmd, args);
  const t = tauri();
  if (t) return t.core.invoke<T>(cmd, args);
  const mock = await import("./mock");
  return mock.mockInvoke(cmd, args ?? {}) as Promise<T>;
}

/** Subscribe to a backend event; returns an unsubscribe function usable synchronously. */
export function listen<T>(event: "pipeline-progress" | "library-changed" | "icloud-progress" | "icloud-finished" | "open-paper" | "figures-changed" | "browser-page" | "browser-new-tab" | "browser-download" | "browser-known" | "tauri://drag-drop" | "remote-status", handler: (payload: T) => void): () => void {
  if (isRemote) return remoteListen(event, handler as (p: unknown) => void);
  let stop: (() => void) | null = null;
  let dead = false;
  const t = tauri();
  const ready = t
    ? t.event.listen<T>(event, (e) => handler(e.payload))
    : import("./mock").then((m) => m.mockListen(event, handler as (p: unknown) => void));
  ready.then((fn) => (dead ? fn() : (stop = fn))).catch(() => {});
  return () => {
    dead = true;
    stop?.();
  };
}

export const api = {
  getOnboardingState: () => invoke<OnboardingState>("get_onboarding_state"),
  listProviders: () => invoke<Provider[]>("list_providers"),
  saveApiKey: (providerId: string, key: string) =>
    invoke<boolean>("save_api_key", { providerId, key }),
  deleteApiKey: (id: string) => invoke<void>("delete_api_key", { id }),
  searchKeysSaved: () => invoke<string[]>("search_keys_saved"),
  saveSearchKey: (id: string, key: string) => invoke<void>("save_search_key", { id, key }),
  probeSearchSource: (id: string) => invoke<number>("probe_search_source", { id }),
  searchOnline: (query: string, limit: number) => invoke<OnlineResult>("search_online", { query, limit }),
  cliInfo: () => invoke<CliInfo[]>("cli_info"),
  cliLatest: (backend: string, version: string | null) => invoke<CliLatest>("cli_latest", { backend, version }),
  cliUpdate: (backend: string) => invoke<string | null>("cli_update", { backend }),
  cliModels: (backend: string) => invoke<CliModel[]>("cli_models", { backend }),
  agentModel: (backend: string) => invoke<AgentChoice>("agent_model", { backend }),
  setAgentModel: (backend: string, c: AgentChoice) => invoke<void>("set_agent_model", { backend, model: c.model, effort: c.effort }),
  listCustomProviders: () => invoke<CustomProvider[]>("list_custom_providers"),
  saveCustomProvider: (provider: CustomProviderInput) => invoke<CustomProvider>("save_custom_provider", { provider }),
  deleteCustomProvider: (id: string) => invoke<void>("delete_custom_provider", { id }),
  fetchCustomModels: (id: string | null, baseUrl: string, requiresKey: boolean, apiKey: string | null) =>
    invoke<ModelEntry[]>("fetch_custom_models", { id, baseUrl, requiresKey, apiKey }),
  probeCustomProvider: (id: string | null, baseUrl: string, requiresKey: boolean, apiKey: string | null, model: string) =>
    invoke<TestResult>("probe_custom_provider", { id, baseUrl, requiresKey, apiKey, model }),
  listModels: (providerId: string) => invoke<ModelEntry[]>("list_models", { providerId }),
  testConnection: (providerId: string, model: string) =>
    invoke<TestResult>("test_connection", { providerId, model }),
  setModelRole: (role: Role, providerId: string, model: string) =>
    invoke<void>("set_model_role", { role, providerId, model }),
  pickFolder: (start?: string) => invoke<string | null>("pick_folder", { start: start ?? null }),
  setLibrarySettings: (
    libraryRoot: string,
    scanRoots: string[],
    inboxMode: InboxMode,
    interval: number,
  ) => invoke<void>("set_library_settings", { libraryRoot, scanRoots, inboxMode, interval }),
  completeOnboarding: () => invoke<void>("complete_onboarding"),
  chatOnce: async (prompt: string, onMsg: (m: ChatMsg) => void) => {
    if (isRemote) return remoteCall<void>("chat_once", { prompt }, onMsg);
    const t = tauri();
    if (!t) return (await import("./mock")).mockChat(prompt, onMsg);
    const channel = new t.core.Channel<ChatMsg>();
    channel.onmessage = onMsg;
    return invoke<void>("chat_once", { prompt, onEvent: channel });
  },

  ocrRegion: (sha256: string, page: number, region: [number, number, number, number]) =>
    invoke<string>("ocr_region", { sha256, page, region }),
  translateBox: async (sha256: string, page: number, region: [number, number, number, number], text: string, onMsg: (m: ChatMsg) => void) => {
    if (isRemote) return remoteCall<Translation>("translate_box", { sha256, page, region, text }, onMsg);
    const t = tauri();
    if (!t) throw new Error("翻译只在应用里可用");
    const channel = new t.core.Channel<ChatMsg>();
    channel.onmessage = onMsg;
    return invoke<Translation>("translate_box", { sha256, page, region, text, onEvent: channel });
  },
  listTranslations: (sha256: string) => invoke<Translation[]>("list_translations", { sha256 }),
  deleteTranslation: (id: number) => invoke<void>("delete_translation", { id }),

  /** `images`: base64 of each picture's bytes, sent along with the text. */
  agentSend: async (sessionId: string | null, text: string, context: AgentContext, backend: AgentBackend, images: { data: string }[], onEvent: (e: AgentEvent) => void) => {
    if (isRemote) return remoteCall<string>("agent_send", { session_id: sessionId, text, context, backend, images }, onEvent);
    const t = tauri();
    if (!t) return (await import("./mock")).mockAgent(sessionId, text, context, onEvent);
    const channel = new t.core.Channel<AgentEvent>();
    channel.onmessage = onEvent;
    return invoke<string>("agent_send", { session_id: sessionId, text, context, backend, images, on_event: channel });
  },
  /** An image file on this Mac (a drop on the assistant): its bytes as base64. */
  agentReadImage: (path: string) => invoke<string>("agent_read_image", { path }),
  /** A stored picture (a name from `agentHistory`) as a `data:` URL. */
  agentImage: (name: string) => invoke<string>("agent_image", { name }),
  agentBackends: () => invoke<AgentBackendInfo[]>("agent_backends"),
  agentInstall: (backend: AgentBackend) => invoke<void>("agent_install", { backend }),
  agentUninstall: (backend: AgentBackend) => invoke<void>("agent_uninstall", { backend }),
  agentCancel: (sessionId: string) => invoke<void>("agent_cancel", { session_id: sessionId }),
  agentReset: (sessionId: string) => invoke<void>("agent_reset", { session_id: sessionId }),
  agentSessions: (limit: number) => invoke<AgentSessionInfo[]>("agent_sessions", { limit }),
  agentHistory: (sessionId: string) => invoke<AgentHistoryTurn[]>("agent_history", { session_id: sessionId }),
  agentDelete: (sessionId: string) => invoke<void>("agent_delete", { session_id: sessionId }),
  /** Take the `turn`-th stored question (0-based) and its answer out of a conversation. */
  agentDeleteTurn: (sessionId: string, turn: number) => invoke<void>("agent_delete_turn", { session_id: sessionId, turn }),

  libraryStats: () => invoke<LibraryStats>("library_stats"),
  /** Sizes of the data directory's parts (not offered to remote browsers). */
  storageUsage: () => invoke<StorageItem[]>("storage_usage"),
  /** Empty the web cache: the only thing the settings delete from the data directory. */
  clearWebCache: () => invoke<Evicted>("clear_web_cache"),
  /** A paper was opened: have its pictures stored in the background (the app only; no-op remotely). */
  extractFigures: (sha256: string) => (isRemote ? Promise.resolve() : invoke<void>("extract_figures", { sha256 })),
  /** Every work with stored pictures. */
  figureOverview: () => invoke<WorkFigures[]>("figure_overview"),
  /** One stored picture as a `data:` URL (where the `paper://` address cannot be used). */
  figureImage: (sha256: string, n: number, small: boolean) => invoke<string>("figure_image", { sha256, n, small }),
  startScan: () => invoke<void>("start_scan"),
  cancelScan: () => invoke<void>("cancel_scan"),
  listWorks: (offset: number, limit: number, sort: SortKey, booksOnly = false) =>
    invoke<Page<WorkSummary>>("list_works", { offset, limit, sort, books_only: booksOnly }),
  workFields: () => invoke<WorkField[]>("work_fields"),
  setWorkField: (workId: number, discipline: string, subfield: string) => invoke<void>("set_work_field", { work_id: workId, discipline, subfield }),
  fieldChoices: () => invoke<[string, string[]][]>("field_choices"),
  dismissWork: (workId: number) => invoke<void>("dismiss_work", { work_id: workId }),
  searchWorks: (text: string, offset: number, limit: number) => invoke<Page<SearchHit>>("search_works", { text, offset, limit }),
  findPapers: (text: string, limit: number) => invoke<FindResult>("find_papers", { text, limit }),
  findQuick: (text: string, limit: number) => invoke<FoundPaper[]>("find_quick", { text, limit }),
  similarWorks: (id: number, limit: number) => invoke<FoundPaper[]>("similar_works", { id, limit }),
  graphTopics: () => invoke<Topic[]>("graph_topics"),
  graphTopic: (id: number) => invoke<Subgraph>("graph_topic", { id }),
  graphNeighborhood: (id: number, hops: number) => invoke<Subgraph>("graph_neighborhood", { id, hops }),
  workGraph: (id: number) => invoke<WorkGraph>("work_graph", { id }),
  graphConcepts: (limit: number) => invoke<Concept[]>("graph_concepts", { limit }),
  conceptWorks: (id: number) => invoke<WorkSummary[]>("concept_works", { id }),
  /** `data`: base64 PNG/JPEG. */
  findByImage: (data: string, limit: number) => invoke<FoundPaper[]>("find_by_image", { data, limit }),
  findByImageFile: (path: string, limit: number) => invoke<FoundPaper[]>("find_by_image_file", { path, limit }),
  pickImage: () => invoke<string | null>("pick_image"),
  organizePlan: () => invoke<OrganizePlan>("organize_plan"),
  organizeApply: (paths: string[]) => invoke<OrganizeResult>("organize_apply", { paths }),
  organizeUndo: (moveId: number) => invoke<string>("organize_undo", { move_id: moveId }),
  organizeRecent: () => invoke<OrganizedMove[]>("organize_recent"),
  organizeSetFolder: (path: string, choice: FolderChoice | null) => invoke<void>("organize_set_folder", { path, choice }),
  setOrganizeSettings: (mode: InboxMode, intervalMinutes: number) =>
    invoke<void>("set_organize_settings", { mode, interval_minutes: intervalMinutes }),
  getWork: (id: number) => invoke<WorkDetail>("get_work", { id }),
  listUnresolved: (offset: number, limit: number, group?: UnresolvedGroup) =>
    invoke<Page<UnresolvedPdf>>("list_unresolved", { offset, limit, group: group ?? null }),
  setFileVerdict: (sha256: string, verdict: "paper" | "book" | "not_paper") =>
    invoke<FileVerdict>("set_file_verdict", { sha256, verdict }),
  clearFileVerdict: (sha256: string) => invoke<FileVerdict>("clear_file_verdict", { sha256 }),
  fileState: (sha256: string) => invoke<FileVerdict>("file_state", { sha256 }),
  listDuplicates: () => invoke<DupGroup[]>("list_duplicates"),
  openPath: (path: string) => invoke<void>("open_path", { path }),
  revealPath: (path: string) => invoke<void>("reveal_path", { path }),
  /** In the browser build: a new tab of the user's own browser. */
  openUrl: (url: string) => (isRemote ? Promise.resolve(void window.open(url, "_blank", "noopener,noreferrer")) : invoke<void>("open_url", { url })),
  /** The browser build keeps its own window state (tabs, pane widths) in this browser. */
  uiStateGet: () => (isRemote ? Promise.resolve(remoteUiState.get()) : invoke<Record<string, unknown>>("ui_state_get")),
  uiStateSet: (state: Record<string, unknown>) => (isRemote ? Promise.resolve(remoteUiState.set(state)) : invoke<void>("ui_state_set", { state })),

  // The built-in browser: one child webview per browser tab, laid over the tab's content area.
  browserOpen: (key: string, url: string, r: Rect) => invoke<void>("browser_open", { key, url, ...r }),
  browserPlace: (key: string, r: Rect, visible: boolean) => invoke<void>("browser_place", { key, ...r, visible }),
  browserAction: (key: string, action: "back" | "forward" | "reload" | "stop" | "save") => invoke<void>("browser_action", { key, action }),
  browserClose: (key: string) => invoke<void>("browser_close", { key }),
  listIcloudPdfs: () => invoke<IcloudListing>("list_icloud_pdfs"),
  downloadIcloud: (paths: string[]) => invoke<void>("download_icloud", { paths }),
  cancelIcloud: () => invoke<void>("cancel_icloud"),
  openPrivacySettings: () => invoke<void>("open_privacy_settings"),

  // Remote use through the relay (settings page; the app only).
  remoteStatus: () => invoke<RemoteStatus>("remote_status"),
  remoteDefaultRelay: () => invoke<string>("remote_default_relay"),
  remoteEnable: (origin: string) => invoke<RemoteStatus>("remote_enable", { origin }),
  remoteDisable: () => invoke<RemoteStatus>("remote_disable"),
  remoteReset: () => invoke<RemoteStatus>("remote_reset"),
};

export interface RemoteStatus {
  enabled: boolean;
  phase: "off" | "connecting" | "ready" | "paired";
  relay_origin: string | null;
  /** Holds the pair secret: show it only on request. */
  pair_url: string | null;
  error: string | null;
}

const remoteUiState = {
  get(): Record<string, unknown> {
    try {
      return JSON.parse(localStorage.getItem("paperca.ui") ?? "{}");
    } catch {
      return {};
    }
  },
  set(state: Record<string, unknown>) {
    try {
      localStorage.setItem("paperca.ui", JSON.stringify(state));
    } catch {
      // private window or storage full: the state just isn't kept
    }
  },
};

export const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

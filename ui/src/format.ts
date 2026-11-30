// Display formatting for library data: sizes, dates, citations and the Chinese labels of
// contract enums (fixed vocabularies from docs/m1-ipc.md, not open-ended text).

import type { DecidedBy, IcloudItem, IcloudLabel, IcloudStage, Stage, UnresolvedPdf, WorkDetail, WorkSummary } from "./api";

export function bytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v >= 100 ? Math.round(v) : +v.toFixed(1)} ${units[i]}`;
}

export const count = (n: number) => n.toLocaleString("zh-CN");

// `works.type` values of books, mirroring `paperca_store::{WHOLE_BOOK_TYPES, BOOK_PART_TYPES}`.
const WHOLE_BOOK = ["book", "monograph", "edited-book", "reference-book"];
const BOOK_PART = ["book-chapter", "book-section", "book-part", "book-track", "reference-entry"];

/** 「书」 / 「书的章节」 for book types, null otherwise. */
export function bookKind(workType: string | null): string | null {
  if (!workType) return null;
  if (WHOLE_BOOK.includes(workType)) return "书";
  if (BOOK_PART.includes(workType)) return "书的章节";
  return null;
}

export function authorLine(w: Pick<WorkSummary, "first_author" | "author_count">): string {
  if (!w.first_author) return "作者不详";
  return w.author_count > 1 ? `${w.first_author} 等 ${w.author_count} 人` : w.first_author;
}

/** "21(3): 455–462" style volume/issue/pages, or null when none is known. */
export function volumeLine(w: Pick<WorkDetail, "volume" | "issue" | "pages">): string | null {
  let s = w.volume ?? "";
  if (w.issue) s += `(${w.issue})`;
  if (w.pages) s += s ? `: ${w.pages}` : `页 ${w.pages}`;
  return s || null;
}

export function when(ms: number): string {
  const d = new Date(ms);
  const now = new Date();
  const hm = d.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" });
  const days = Math.floor((new Date(now.toDateString()).getTime() - new Date(d.toDateString()).getTime()) / 86_400_000);
  if (days === 0) return `今天 ${hm}`;
  if (days === 1) return `昨天 ${hm}`;
  if (d.getFullYear() === now.getFullYear()) return `${d.getMonth() + 1} 月 ${d.getDate()} 日`;
  return `${d.getFullYear()} 年 ${d.getMonth() + 1} 月 ${d.getDate()} 日`;
}

export const STAGE_LABEL: Record<Stage, string> = {
  discover: "查找 PDF",
  hash: "计算文件指纹",
  inspect: "读取文本",
  ocr: "识别扫描件文字",
  front: "读书名页和版权页",
  metadata: "查询元数据",
  classify: "判断是不是论文",
  extract: "抽取元数据",
  index: "建立索引",
  embed: "计算语义向量",
  graph: "整理知识图谱",
  fields: "标注学科",
  done: "扫描完成",
  error: "扫描中断",
};

const REASON_LABEL: Record<string, string> = {
  "no identifier": "没找到 DOI、arXiv 编号或 ISBN",
  "lookup failed": "有编号，但查不到元数据",
  "title mismatch": "查到的标题和首页对不上",
  unreadable: "文件打不开",
};
export const reasonLabel = (r: string) => REASON_LABEL[r] ?? r;

/** What the unresolved row (and the file reader) says after the user marks a file. */
export function fileVerdictStatus(
  file: {
    user_verdict: string | null;
    extract_outcome: string | null;
    extract_reason: string | null;
    meta_state: string;
    text_quality?: string | null;
    work_id?: number | null;
  },
  running: boolean,
  stage: Stage | null,
): string | null {
  const v = file.user_verdict;
  if (v === "not_paper") return "已标为不是论文，以后不再判断";
  if (v !== "paper" && v !== "book") return null;
  if (file.work_id) return "已加入论文库";
  if (running) {
    if (!stage || stage === "discover" || stage === "hash" || stage === "embed" || stage === "graph") {
      return "等当前扫描结束，再处理这一份";
    }
    if (stage !== "done" && stage !== "error") return `正在${STAGE_LABEL[stage]}`;
    return "正在处理";
  }
  if (file.extract_outcome === "not_paper") return "模型仍认为这不是论文";
  if (file.extract_outcome === "rejected") {
    const reason = file.extract_reason ?? "";
    if (reason === "no readable text") return "文件里没有能读的文字";
    if (reason.startsWith("title not found")) return "读出的标题在正文里对不上";
    return "没能读出题录";
  }
  if (file.text_quality === "empty" || file.text_quality === null) return "没有能读的文字";
  if (file.meta_state === "unresolved") return "查到的记录和这一份对不上";
  if (file.meta_state === "failed") return "查询失败了，可以再点一次";
  if (file.meta_state === "pending") return "等待处理";
  return v === "book" ? "已记为书，还没有题录" : "已记为论文，还没有题录";
}

export const QUALITY_LABEL: Record<string, string> = {
  good: "",
  poor: "文本层质量差",
  empty: "没有文本层，可能是扫描件",
};

const FIELD_LABEL: Record<string, string> = {
  title: "标题",
  authors: "作者",
  year: "年份",
  venue: "期刊",
  volume: "卷",
  issue: "期",
  pages: "页码",
  doi: "DOI",
  abstract: "摘要",
  abstract_text: "摘要",
  arxiv_id: "arXiv",
  pmid: "PMID",
  pmcid: "PMCID",
  cited_by_count: "被引次数",
  oa_url: "开放获取链接",
  isbns: "ISBN",
  publisher: "出版社",
  series: "丛书",
  keywords: "关键词",
  type: "类型",
  language: "语言",
};
export const fieldLabel = (f: string) => FIELD_LABEL[f] ?? f;

const SOURCE_LABEL: Record<string, string> = {
  crossref: "Crossref",
  openalex: "OpenAlex",
  arxiv: "arXiv",
  biorxiv: "bioRxiv",
  idconv: "PMC ID 转换",
  pdf: "PDF 文本",
  llm: "大模型从 PDF 读出",
  openalex_title: "OpenAlex（按标题匹配）",
  crossref_title: "Crossref（按标题匹配）",
  user: "你",
};
export const sourceLabel = (s: string) => SOURCE_LABEL[s.toLowerCase()] ?? s;

/** macOS (⌘ shortcuts, iCloud); Windows otherwise. */
export const IS_MAC = /Mac/.test(navigator.userAgent);
/** The shortcut modifier as the platform writes it: `⌘F` / `Ctrl+F`. */
export const MOD = IS_MAC ? "⌘" : "Ctrl+";
/** The platform's own words for the computer, its file manager, trash and PDF viewer. */
export const THIS_COMPUTER = IS_MAC ? "这台 Mac" : "这台电脑";
export const FILE_MANAGER = IS_MAC ? "访达" : "资源管理器";
export const TRASH = IS_MAC ? "废纸篓" : "回收站";
export const OPEN_DEFAULT = IS_MAC ? "用预览打开" : "用默认应用打开";
export const REVEAL = `在${FILE_MANAGER}中显示`;

// Paths come from the backend in the platform's own form: `/` on macOS, `\` on Windows.
const lastSep = (p: string) => Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
/** The separator `p` is written with. */
export const sepOf = (p: string): string => (p.includes("\\") && !p.includes("/") ? "\\" : "/");
/** The last component of a path. */
export const baseName = (p: string): string => p.slice(lastSep(p) + 1);
/** `dir` joined with `name`, in `dir`'s own separator. */
export const joinPath = (dir: string, name: string): string => dir.replace(/[\\/]+$/, "") + sepOf(dir) + name;
/** Whether `p` lies below `root`. */
export const isUnder = (p: string, root: string): boolean => p.startsWith(root + "/") || p.startsWith(root + "\\");

/** Split a path into its directory (with trailing slash, home shortened to ~) and file name. */
export function splitPath(path: string, home?: string | null): { dir: string; name: string } {
  const i = lastSep(path);
  let dir = i >= 0 ? path.slice(0, i + 1) : "";
  if (home && isUnder(dir, home)) dir = "~" + dir.slice(home.length);
  return { dir, name: path.slice(i + 1) };
}

export const ICLOUD_STAGE_LABEL: Record<IcloudStage, string> = {
  download: "从 iCloud 下载",
  hash: "计算文件指纹",
  inspect: "读取文本",
  ocr: "识别扫描件文字",
  front: "读书名页和版权页",
  metadata: "查询元数据",
  classify: "判断是不是论文",
  extract: "抽取元数据",
  copy:"复制论文到论文库",
  index: "建立索引",
  done: "完成",
  error: "中断",
};

/** `/Users/me/Papers` as `~/Papers`. */
export function tildePath(path: string, home?: string | null): string {
  if (home && (path === home || isUnder(path, home))) return "~" + path.slice(home.length);
  return path;
}

/** Folder as shown in the iCloud list: the iCloud Drive root reads as "iCloud 云盘". */
export const icloudFolderLabel = (folder: string) =>
  folder.replace(/^~\/Library\/Mobile Documents\/com~apple~CloudDocs/, "iCloud 云盘");

const pct = (x: number) => `${Math.round(x * 100)}%`;
export const percent = pct;

/** How a verdict was reached, in plain words. */
export const DECIDED_BY_LABEL: Record<DecidedBy, string> = {
  identifier: "看编号",
  head: "看首页",
  name: "看文件名",
  llm: "大模型判断",
};

const DECIDED_BY_HINT: Record<DecidedBy, string> = {
  identifier: "文件名或下载来源里有 DOI、arXiv 等编号，按编号认定为论文候选",
  head: "依据首页开头的文字判断",
  name: "只依据文件名、文件夹、大小和 Spotlight 信息判断，没有打开文件",
  llm: "大模型读了前两页文字后判断",
};

export const decidedByLabel = (d: DecidedBy | null) => (d ? DECIDED_BY_LABEL[d] : "");
export const decidedByHint = (d: DecidedBy | null) => (d ? DECIDED_BY_HINT[d] : "还没有判断过");

export type BadgeTone = "paper" | "not" | "unsure" | "supp";

/** A verdict as a badge: 论文 / 不是论文 / 拿不准 / 补充材料, with its probability. */
export function judgmentBadge(
  v: { label: IcloudLabel; p_paper: number; supplementary: boolean; decided_by: DecidedBy | null } | null,
): { text: string; tone: BadgeTone; hint: string } {
  if (!v) return { text: "未判断", tone: "unsure", hint: "还没有对这个文件做判断" };
  const hint = `判断为论文的概率 ${pct(v.p_paper)}（${decidedByHint(v.decided_by)}）`;
  if (v.supplementary) return { text: "补充材料", tone: "supp", hint: `看起来是某篇论文的补充材料，不算论文本身（${decidedByHint(v.decided_by)}）` };
  if (v.label === "paper") return { text: `像论文 ${pct(v.p_paper)}`, tone: "paper", hint };
  if (v.label === "not_paper") return { text: `不是论文 ${pct(1 - v.p_paper)}`, tone: "not", hint };
  // Unsure from the file name alone carries no useful probability (it can read 0%): say why instead.
  if (v.decided_by === "name") return { text: "拿不准：只看了文件名", tone: "unsure", hint };
  return { text: `拿不准 ${pct(v.p_paper)}`, tone: "unsure", hint };
}

export const verdictBadge = (v: IcloudItem["verdict"]) => judgmentBadge(v);

/** The unresolved file's judgment as a badge (supplementary material is recognised by doc type). */
export function unresolvedBadge(u: UnresolvedPdf) {
  if (!u.label || u.p_paper === null) return judgmentBadge(null);
  return judgmentBadge({
    label: u.label,
    p_paper: u.p_paper,
    supplementary: u.doc_type === "supplementary_material" && u.decided_by !== null,
    decided_by: u.decided_by,
  });
}

export async function copyText(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    document.execCommand("copy");
    ta.remove();
  }
}

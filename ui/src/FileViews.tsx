// File-level views on the library sheet: PDFs that were not resolved to a work, and
// byte-identical duplicate files. Unresolved files can be read in the app, and the user
// can mark one as a paper, a book, or not a paper.

import { isRemote } from "./remote";
import { useCallback, useEffect, useState } from "react";
import { api, errText, type DupGroup, type UnresolvedGroup, type UnresolvedPdf } from "./api";
import {
  bytes,
  count,
  decidedByHint,
  decidedByLabel,
  fileVerdictStatus,
  QUALITY_LABEL,
  reasonLabel,
  FILE_MANAGER,
  REVEAL,
  sepOf,
  splitPath,
  unresolvedBadge,
  type BadgeTone,
} from "./format";
import type { LibraryStatus } from "./status";
import { usePaged, VirtualList } from "./virtual";
import { openFile } from "./works";

type Verdict = "paper" | "book" | "not_paper";

/** A long folder keeps its end, the part next to the file ("…/My EndNote Library.Data/PDF"). */
function tailDir(dir: string, max = 56): string {
  if (dir.length <= max) return dir;
  const sep = sepOf(dir);
  const parts = dir.split(sep);
  let out = "";
  for (let i = parts.length - 1; i > 0; i--) {
    const next = parts[i] + (out ? sep + out : "");
    if (next.length + 2 > max) break;
    out = next;
  }
  return out ? `…${sep}${out}` : `…${dir.slice(-max)}`;
}

const VERDICTS: { v: Verdict; label: string }[] = [
  { v: "paper", label: "是论文" },
  { v: "book", label: "是书" },
  { v: "not_paper", label: "不是论文" },
];

/** 是论文 / 是书 / 不是论文; once decided, what was decided and 撤销. Clicks do not select the row. */
export function DecisionButtons(props: { verdict: string | null; onChoose: (v: Verdict) => void; onUndo: () => void }) {
  const chosen = VERDICTS.find((b) => b.v === props.verdict);
  return (
    <span className="filerow-actions" onClick={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
      {chosen ? (
        <>
          <span className="decided">已标为「{chosen.label.replace(/^是/, "")}」</span>
          <button className="act" onClick={props.onUndo}>撤销</button>
        </>
      ) : (
        VERDICTS.map((b) => (
          <button key={b.v} className="act" onClick={() => props.onChoose(b.v)}>
            {b.label}
          </button>
        ))
      )}
    </span>
  );
}

function useFlash() {
  const [flash, setFlash] = useState<string | null>(null);
  const [bad, setBad] = useState(false);
  useEffect(() => {
    if (!flash) return;
    const t = setTimeout(() => setFlash(null), 4000);
    return () => clearTimeout(t);
  }, [flash]);
  const say = useCallback((msg: string, isError = false) => {
    setBad(isError);
    setFlash(msg);
  }, []);
  const act = useCallback((p: Promise<void>) => void p.catch((e) => say(errText(e), true)), [say]);
  return { flash, bad, say, act };
}

type GroupMeta = { key: UnresolvedGroup; title: string; tone: BadgeTone; note: string; startOpen: boolean };

const GROUPS: GroupMeta[] = [
  { key: "likely", title: "像论文", tone: "paper", note: "按把握从高到低排；多半是论文，只是查不到元数据", startOpen: true },
  { key: "unsure", title: "拿不准", tone: "unsure", note: "模型也没把握，或者还没判断过", startOpen: true },
  { key: "not_paper", title: "不是论文", tone: "not", note: "手册、规则书、发票、讲义之类", startOpen: false },
  { key: "supplement", title: "补充材料", tone: "supp", note: "某篇论文附带的补充材料，本身不算论文", startOpen: false },
];

type Seg = { g: GroupMeta; start: number; len: number };

export function UnresolvedView(props: { status: LibraryStatus; home: string | null }) {
  const fLikely = useCallback((o: number, l: number) => api.listUnresolved(o, l, "likely"), []);
  const fUnsure = useCallback((o: number, l: number) => api.listUnresolved(o, l, "unsure"), []);
  const fNot = useCallback((o: number, l: number) => api.listUnresolved(o, l, "not_paper"), []);
  const fSupp = useCallback((o: number, l: number) => api.listUnresolved(o, l, "supplement"), []);
  const likely = usePaged<UnresolvedPdf>("unresolved:likely", fLikely);
  const unsure = usePaged<UnresolvedPdf>("unresolved:unsure", fUnsure);
  const notPaper = usePaged<UnresolvedPdf>("unresolved:not_paper", fNot);
  const supp = usePaged<UnresolvedPdf>("unresolved:supplement", fSupp);
  const data: Record<UnresolvedGroup, ReturnType<typeof usePaged<UnresolvedPdf>>> = {
    likely,
    unsure,
    not_paper: notPaper,
    supplement: supp,
  };
  const { flash, bad, say } = useFlash();
  const [sel, setSel] = useState<string | null>(null);
  const [open, setOpen] = useState<Record<UnresolvedGroup, boolean>>(
    () => Object.fromEntries(GROUPS.map((g) => [g.key, g.startOpen])) as Record<UnresolvedGroup, boolean>,
  );

  const refreshers = [likely.refresh, unsure.refresh, notPaper.refresh, supp.refresh];
  useEffect(() => {
    if (props.status.tick) refreshers.forEach((r) => r());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.status.tick]);

  const totals = GROUPS.map((g) => data[g.key].total);
  const loading = totals.some((t) => t === null);
  const total = totals.reduce<number>((n, t) => n + (t ?? 0), 0);
  const firstError = GROUPS.map((g) => data[g.key].error).find(Boolean) ?? null;

  // One virtual list over [header, rows...] of every non-empty group; collapsed groups keep only the header.
  const segs: Seg[] = [];
  let rows = 0;
  for (const g of GROUPS) {
    const n = data[g.key].total ?? 0;
    if (n === 0) continue;
    const len = 1 + (open[g.key] ? n : 0);
    segs.push({ g, start: rows, len });
    rows += len;
  }
  const segsKey = segs.map((s) => `${s.g.key}:${s.start}:${s.len}`).join("|");

  const onRange = useCallback(
    (start: number, end: number) => {
      for (const s of segs) {
        if (s.len <= 1) continue;
        const lo = Math.max(start, s.start + 1) - s.start - 1;
        const hi = Math.min(end, s.start + s.len) - s.start - 1;
        if (hi > lo) data[s.g.key].ensure(lo, hi);
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [segsKey],
  );

  const renderRow = (i: number) => {
    const seg = segs.find((s) => i >= s.start && i < s.start + s.len);
    if (!seg) return null;
    const { g } = seg;
    if (i === seg.start) {
      const n = data[g.key].total ?? 0;
      return (
        <button
          className={`grouphead ${g.tone}`}
          aria-expanded={open[g.key]}
          onClick={() => setOpen((o) => ({ ...o, [g.key]: !o[g.key] }))}
        >
          <span className={`caret${open[g.key] ? " open" : ""}`} aria-hidden />
          <span className={`verdict ${g.tone}`}>{g.title}</span>
          <span className="tabular">{count(n)} 个</span>
          <span className="faint small grouphead-note">{g.note}</span>
        </button>
      );
    }
    const u = data[g.key].get(i - seg.start - 1);
    if (!u) return <div className="work loading" aria-hidden><span /><span /></div>;
    const { dir, name } = splitPath(u.path, props.home);
    const quality = u.text_quality ? QUALITY_LABEL[u.text_quality] : "";
    const badge = unresolvedBadge(u);
    const line = fileVerdictStatus(u, props.status.running, props.status.progress?.stage ?? null);
    const choose = (v: Verdict) => {
      void api.setFileVerdict(u.sha256, v).then(
        (r) => {
          refreshers.forEach((fn) => fn());
          say(r.verdict === "not_paper" ? "已标为不是论文，以后不再判断" : r.started ? "正在处理这一份" : "已记下，等当前扫描结束再处理");
        },
        (e) => say(errText(e), true),
      );
    };
    const undo = () => {
      void api.clearFileVerdict(u.sha256).then(
        () => {
          refreshers.forEach((fn) => fn());
          say("已撤销");
        },
        (e) => say(errText(e), true),
      );
    };
    return (
      <div className={`filerow${sel === u.sha256 ? " on" : ""}`} onClick={() => setSel(u.sha256)} onDoubleClick={() => void openFile(u.sha256, name, u.path)}>
        <div className="filerow-main">
          <div className="filerow-name" title={u.path}>{name}</div>
          <div className="filerow-dir" title={u.path}>{tailDir(dir)}</div>
          <div className="filerow-why">
            <span className={`verdict ${badge.tone}`} title={badge.hint}>{badge.text}</span>
            {u.decided_by && <span className="by" title={decidedByHint(u.decided_by)}>{decidedByLabel(u.decided_by)}</span>}
            <span className="reason">{reasonLabel(u.reason)}</span>
            {quality && <span>{quality}</span>}
            <span className="tabular">{u.page_count === null ? "页数未知" : `${u.page_count} 页`}</span>
            {u.pdf_title && <span className="pdf-title">首页标题「{u.pdf_title}」</span>}
          </div>
          {line && <div className="file-status">{line}</div>}
        </div>
        {/* The buttons float over the row's right end, only on the row under the pointer or
            selected, so names and folders keep their room. */}
        <div className="filerow-side">
          <span className="filerow-actions" onClick={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
            <button className="act" onClick={() => openFile(u.sha256, name, u.path)}>在应用里读</button>
          </span>
          <DecisionButtons verdict={u.user_verdict} onChoose={choose} onUndo={undo} />
        </div>
      </div>
    );
  };

  return (
    <section className="library">
      <header className="library-head">
        <div className="library-title">
          <h2>未识别</h2>
          {total > 0 && <span className="faint">{count(total)} 个 PDF</span>}
        </div>
      </header>
      <p className="view-lede muted">
        这些 PDF 没查到元数据，按像不像论文分组。拿不准的你可以自己定：把鼠标移到一行上，点「是论文」「是书」或「不是论文」。
      </p>
      {loading && !firstError ? (
        <div className="list-pending" />
      ) : firstError && total === 0 ? (
        <div className="empty"><p className="error">{firstError}</p><div className="row"><button onClick={() => refreshers.forEach((r) => r())}>重试</button></div></div>
      ) : total === 0 ? (
        <div className="empty">
          <h2>没有未识别的 PDF</h2>
          <p className="muted">{props.status.stats?.last_scan_at ? "扫描到的 PDF 都对上了论文。" : "还没有扫描过。扫描之后，认不出来的 PDF 会列在这里。"}</p>
        </div>
      ) : (
        <VirtualList count={rows} rowHeight={112} activeIndex={-1} renderRow={renderRow} onRange={onRange} label="未识别的 PDF" />
      )}
      {flash && <footer className="library-foot"><span className={bad ? "error" : "muted"}>{flash}</span></footer>}
    </section>
  );
}

export function DuplicatesView(props: { status: LibraryStatus; home: string | null }) {
  const [groups, setGroups] = useState<DupGroup[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { flash, act } = useFlash();
  const tick = props.status.tick;

  useEffect(() => {
    let live = true;
    api.listDuplicates().then(
      (g) => live && (setGroups(g), setError(null)),
      (e) => live && setError(errText(e)),
    );
    return () => {
      live = false;
    };
  }, [tick]);

  const wasted = groups?.reduce((n, g) => n + g.size * (g.paths.length - 1), 0) ?? 0;

  return (
    <section className="library">
      <header className="library-head">
        <div className="library-title">
          <h2>重复文件</h2>
          {groups && groups.length > 0 && <span className="faint">{count(groups.length)} 组，多占 {bytes(wasted)}</span>}
        </div>
      </header>
      <p className="view-lede muted">
        每组里的文件内容完全相同，只是存在了不同位置。Paperca 不会删除它们；想清理的话，在{FILE_MANAGER}里自己挑一份留下。
      </p>
      {error ? (
        <div className="empty"><p className="error">{error}</p></div>
      ) : groups === null ? (
        <div className="list-pending" />
      ) : groups.length === 0 ? (
        <div className="empty">
          <h2>没有重复文件</h2>
          <p className="muted">{props.status.stats?.last_scan_at ? "扫描到的 PDF 每份内容都只存了一处。" : "还没有扫描过。"}</p>
        </div>
      ) : (
        <div className="dups">
          {groups.map((g) => (
            <section key={g.sha256} className="dup">
              <header className="dup-head">
                <span className="dup-name">{splitPath(g.paths[0]).name}</span>
                <span className="faint small tabular">
                  {g.paths.length} 份，每份 {bytes(g.size)}，多占 {bytes(g.size * (g.paths.length - 1))}
                </span>
              </header>
              <ul>
                {g.paths.map((p) => {
                  const { dir, name } = splitPath(p, props.home);
                  return (
                    <li key={p}>
                      <span className="dup-path" title={p}>
                        <span className="dir">{dir}</span>
                        <span className="name">{name}</span>
                      </span>
                      {!isRemote && <button className="act" onClick={() => act(api.revealPath(p))}>{REVEAL}</button>}
                    </li>
                  );
                })}
              </ul>
            </section>
          ))}
        </div>
      )}
      {flash && <footer className="library-foot"><span className="error">{flash}</span></footer>}
    </section>
  );
}

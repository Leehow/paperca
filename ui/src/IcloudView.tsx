// "iCloud 未下载": PDFs the scan found as iCloud placeholders. Each is judged from its listing
// alone (name, folder, size, Spotlight info; nothing is opened or downloaded). Papers are
// pre-checked; the chosen ones are downloaded, processed, and the papers copied into the library.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errText, type IcloudItem, type IcloudListing } from "./api";
import { baseName, bytes, count, decidedByLabel, ICLOUD_STAGE_LABEL, icloudFolderLabel, tildePath, verdictBadge } from "./format";
import type { IcloudJob } from "./icloud";
import type { LibraryStatus } from "./status";

type Group = { folder: string; items: IcloudItem[] };

function groupByFolder(items: IcloudItem[]): Group[] {
  const groups: Group[] = [];
  for (const it of items) {
    const last = groups[groups.length - 1];
    if (last && last.folder === it.folder) last.items.push(it);
    else groups.push({ folder: it.folder, items: [it] });
  }
  return groups;
}

const fileName = baseName;

/** Checkbox with a mixed state (folder rows). */
function Tri(props: { checked: boolean; mixed: boolean; disabled?: boolean; label: string; onChange: () => void }) {
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (ref.current) ref.current.indeterminate = props.mixed && !props.checked;
  }, [props.mixed, props.checked]);
  return (
    <input
      ref={ref}
      type="checkbox"
      aria-label={props.label}
      checked={props.checked}
      disabled={props.disabled}
      onChange={props.onChange}
      onClick={(e) => e.stopPropagation()}
    />
  );
}

export function IcloudView(props: { status: LibraryStatus; job: IcloudJob; home: string | null; libraryRoot: string | null }) {
  const { job, home } = props;
  const [listing, setListing] = useState<IcloudListing | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [sel, setSel] = useState<Set<string>>(new Set());
  const seeded = useRef(false);
  const [confirming, setConfirming] = useState(false);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());

  const reloadKey = `${props.status.tick}:${job.summary ? "s" : ""}`;
  const load = useCallback(() => {
    return api.listIcloudPdfs().then(
      (l) => {
        setListing(l);
        setError(null);
        // First load: pre-check the likely papers. Later loads keep the user's choices.
        const first = !seeded.current;
        seeded.current = true;
        setSel((prev) => {
          if (first) return new Set(l.items.filter((i) => i.selected_default).map((i) => i.path));
          const paths = new Set(l.items.map((i) => i.path));
          return new Set([...prev].filter((p) => paths.has(p)));
        });
      },
      (e) => setError(errText(e)),
    );
  }, []);

  useEffect(() => {
    void load();
  }, [load, reloadKey]);

  const groups = useMemo(() => groupByFolder(listing?.items ?? []), [listing]);
  const selected = useMemo(() => (listing?.items ?? []).filter((i) => sel.has(i.path)), [listing, sel]);
  const selectedBytes = selected.reduce((n, i) => n + i.size, 0);
  const papers = (listing?.items ?? []).filter((i) => i.selected_default);
  const busy = job.running;

  const toggle = (path: string) =>
    setSel((s) => {
      const n = new Set(s);
      if (!n.delete(path)) n.add(path);
      return n;
    });
  const toggleFolder = (g: Group) =>
    setSel((s) => {
      const n = new Set(s);
      const all = g.items.every((i) => n.has(i.path));
      for (const i of g.items) {
        if (all) n.delete(i.path);
        else n.add(i.path);
      }
      return n;
    });
  const toggleCollapsed = (folder: string) =>
    setCollapsed((c) => {
      const n = new Set(c);
      if (!n.delete(folder)) n.add(folder);
      return n;
    });

  const total = listing?.items.length ?? 0;
  const start = () => {
    setConfirming(false);
    void job.start(selected.map((i) => i.path));
  };
  const root = tildePath(props.libraryRoot ?? "~/Papers", home);

  return (
    <section className="library icloud">
      <header className="library-head">
        <div className="library-title">
          <h2>iCloud 未下载</h2>
          {total > 0 && <span className="faint">{count(total)} 个 PDF，共 {bytes(listing?.total_bytes ?? 0)}</span>}
        </div>
      </header>
      <p className="view-lede muted">
        这些 PDF 只存在 iCloud 里，还没下载到这台 Mac。下面的判断只看文件名（含里面的 DOI、arXiv 编号）、所在文件夹、大小和 Spotlight 里的信息，没有打开文件，也没有下载任何内容；有编号的会先查一下元数据，显示在文件名下面。
        勾选后下载；其中确认是论文的，会复制一份到 {root}，iCloud 里的原件不动，照常同步。
      </p>

      {job.running && <RunPanel job={job} />}
      {!job.running && job.summary && <SummaryPanel job={job} root={root} home={home} />}
      {!job.running && job.error && (
        <div className="run-panel bad" role="alert">
          <p className="run-line"><strong>下载中断了</strong> {job.error}</p>
          <button className="act" onClick={job.dismiss}>知道了</button>
        </div>
      )}

      {listing === null && !error ? (
        <div className="list-pending"><p className="faint pending-note">正在读取文件信息…</p></div>
      ) : error && !listing ? (
        <div className="empty"><p className="error">{error}</p><div className="row"><button onClick={() => void load()}>重试</button></div></div>
      ) : total === 0 ? (
        <div className="empty">
          <h2>没有未下载的 PDF</h2>
          <p className="muted">
            {props.status.stats?.last_scan_at
              ? "扫描时没有发现只存在 iCloud 里的 PDF，或者它们都已经下载了。"
              : "还没有扫描过。扫描之后，iCloud 里未下载的 PDF 会列在这里。"}
          </p>
        </div>
      ) : (
        <>
          <div className="toolbar icloud-tools">
            <span className="faint small">
              {papers.length > 0 ? `其中 ${count(papers.length)} 个看起来是论文，已预先勾选` : "没有判断为论文的文件，要下哪些请自己勾选"}
            </span>
            <div className="sort" role="group" aria-label="选择">
              <button disabled={busy} onClick={() => setSel(new Set(papers.map((i) => i.path)))}>只选论文</button>
              <button disabled={busy} onClick={() => setSel(new Set((listing?.items ?? []).map((i) => i.path)))}>全选</button>
              <button disabled={busy} onClick={() => setSel(new Set())}>清空</button>
            </div>
          </div>
          <div className="icloud-list" role="list">
            {groups.map((g) => {
              const n = g.items.filter((i) => sel.has(i.path)).length;
              const open = !collapsed.has(g.folder);
              const folderBytes = g.items.reduce((a, i) => a + i.size, 0);
              return (
                <section key={g.folder} className="ic-group" role="listitem">
                  <header className="ic-folder">
                    <Tri
                      checked={n === g.items.length}
                      mixed={n > 0}
                      disabled={busy}
                      label={`选择文件夹 ${g.folder} 里的全部文件`}
                      onChange={() => toggleFolder(g)}
                    />
                    <button className="ic-fold" aria-expanded={open} onClick={() => toggleCollapsed(g.folder)} title={g.folder}>
                      <span className={`caret${open ? " open" : ""}`} aria-hidden />
                      <span className="ic-folder-name">{icloudFolderLabel(g.folder)}</span>
                    </button>
                    <span className="faint small tabular">
                      {n > 0 ? `选 ${n}/${g.items.length}` : `${g.items.length} 个`} · {bytes(folderBytes)}
                    </span>
                  </header>
                  {open &&
                    g.items.map((it) => {
                      const badge = verdictBadge(it.verdict);
                      const r = it.resolved;
                      return (
                        <label key={it.path} className={`ic-row${sel.has(it.path) ? " on" : ""}`} title={it.path}>
                          <input type="checkbox" checked={sel.has(it.path)} disabled={busy} onChange={() => toggle(it.path)} />
                          <span className="ic-main">
                            <span className="ic-name">{fileName(it.path)}</span>
                            {r && (
                              <span className="ic-resolved" title="按文件名或下载来源里的编号查到的记录，还没有和 PDF 本身核对">
                                《{r.title}》{[r.first_author, r.year].filter(Boolean).join(" ")} · 未核对
                              </span>
                            )}
                          </span>
                          <span className="faint small ic-by">{decidedByLabel(it.verdict?.decided_by ?? null)}</span>
                          <span className={`verdict ${badge.tone}`} title={badge.hint}>{badge.text}</span>
                          <span className="faint small tabular ic-size">{bytes(it.size)}</span>
                        </label>
                      );
                    })}
                </section>
              );
            })}
          </div>
          <footer className="icloud-foot">
            <span className="tabular">
              {selected.length > 0 ? (
                <>已选 <strong>{count(selected.length)}</strong> 个，{bytes(selectedBytes)}</>
              ) : (
                <span className="faint">还没有选文件</span>
              )}
            </span>
            <button className="primary" disabled={busy || selected.length === 0} onClick={() => setConfirming(true)}>
              下载选中的 {selected.length} 个（{bytes(selectedBytes)}）
            </button>
          </footer>
        </>
      )}

      {confirming && (
        <div className="modal-back" onClick={() => setConfirming(false)}>
          <div className="modal" role="dialog" aria-modal="true" aria-labelledby="ic-confirm-title" onClick={(e) => e.stopPropagation()}>
            <h3 id="ic-confirm-title">下载 {count(selected.length)} 个 PDF，共 {bytes(selectedBytes)}？</h3>
            <p className="notice bad">如果现在连的是按流量计费的网络，先别下。</p>
            <p className="muted">
              这些文件会从 iCloud 下载到这台 Mac，计入当前网络的流量。下载完成后，确认是论文的会复制到 {root}；其余文件只留在原处。
              随时可以取消，已经下载好的不会丢。
            </p>
            <div className="modal-actions">
              <button onClick={() => setConfirming(false)}>先不下</button>
              <button className="primary" autoFocus onClick={start}>开始下载</button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}

function RunPanel(props: { job: IcloudJob }) {
  const p = props.job.progress;
  if (!p) return null;
  const downloading = p.stage === "download";
  const frac = downloading && p.bytes_total > 0 ? p.bytes_done / p.bytes_total : p.total > 0 ? p.done / p.total : 0;
  return (
    <div className="run-panel" role="status" aria-live="polite">
      <div className="run-line">
        <span className="scan-stage">{ICLOUD_STAGE_LABEL[p.stage]}</span>
        <span className="scan-count tabular">
          {count(p.done)} / {count(p.total)}
          {downloading && p.bytes_total > 0 && ` · ${bytes(p.bytes_done)} / ${bytes(p.bytes_total)}`}
        </span>
        <button className="act" onClick={() => void props.job.cancel()}>取消</button>
      </div>
      <div className="meter" aria-hidden><i style={{ width: `${Math.max(2, Math.min(100, frac * 100))}%` }} /></div>
      {p.current && <p className="faint small run-current">{p.current}</p>}
    </div>
  );
}

function SummaryPanel(props: { job: IcloudJob; root: string; home: string | null }) {
  const s = props.job.summary!;
  const failed = s.failures.length;
  const headline =
    s.copied > 0
      ? `下载 ${count(s.downloaded)} 个，识别出 ${count(s.papers)} 篇论文，已复制到 ${props.root}`
      : s.papers > 0
        ? `下载 ${count(s.downloaded)} 个，识别出 ${count(s.papers)} 篇论文，库里都已经有了`
        : `下载 ${count(s.downloaded)} 个，没有识别出论文`;
  return (
    <div className={`run-panel done${failed > 0 ? " warn" : ""}`} role="status">
      <p className="run-line">
        <strong>{s.cancelled ? "已取消。" : ""}{headline}</strong>
        <button className="act" onClick={props.job.dismiss}>好</button>
      </p>
      {s.copied > 0 && s.copied !== s.papers && (
        <p className="faint small">其中新复制 {count(s.copied)} 篇，{count(s.already_in_library)} 篇库里原本就有。</p>
      )}
      {failed > 0 && (
        <details className="run-fail">
          <summary>{count(failed)} 个没有成功</summary>
          <ul>
            {s.failures.map((f) => (
              <li key={f.path}>
                <span className="name" title={f.path}>{fileName(f.path)}</span>
                <span className="faint small">{f.error}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

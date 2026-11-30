// The Downloads organizer (DESIGN §6.7), confirm mode: what Paperca proposes for each PDF in
// ~/Downloads, chosen by the user, carried out on confirm, and undoable afterwards.

import { useCallback, useEffect, useMemo, useState } from "react";
import { api, errText, type FolderChoice, type InboxMode, type OrganizedMove, type OrganizeFolder, type OrganizeItem, type OrganizePlan, type OrganizeResult } from "./api";
import { authorLine, bookKind, count, isUnder, splitPath, when } from "./format";
import type { LibraryStatus } from "./status";

/** `/Users/me/Papers/2021/x.pdf` under root `/Users/me/Papers` as `2021/x.pdf`. */
function under(root: string | null, p: string): string {
  if (root && isUnder(p, root)) return p.slice(root.length + 1);
  return p;
}

const MODES: { value: InboxMode; label: string; hint: string }[] = [
  { value: "auto", label: "自动", hint: "定时检查下载文件夹，认出的论文和学术书直接移进论文库" },
  { value: "confirm", label: "确认", hint: "定时检查，只列在这里，等你点执行" },
  { value: "off", label: "关", hint: "不检查下载文件夹" },
];
const INTERVALS = [5, 15, 30, 60];

/** Mode and interval of the periodic Downloads check, saved as they change. */
function Schedule() {
  const [mode, setMode] = useState<InboxMode | null>(null);
  const [every, setEvery] = useState(60);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    api.getOnboardingState().then(
      (s) => {
        setMode(s.inbox_mode);
        setEvery(s.inbox_check_interval_minutes);
      },
      (e) => setErr(errText(e)),
    );
  }, []);
  const save = (m: InboxMode, n: number) => {
    setMode(m);
    setEvery(n);
    api.setOrganizeSettings(m, n).catch((e) => setErr(errText(e)));
  };
  if (!mode) return null;
  return (
    <div className="org-schedule" role="group" aria-label="定时整理">
      <div className="sort" role="radiogroup" aria-label="整理方式">
        {MODES.map((m) => (
          <button key={m.value} role="radio" aria-checked={mode === m.value} className={mode === m.value ? "on" : ""} title={m.hint} onClick={() => save(m.value, every)}>
            {m.label}
          </button>
        ))}
      </div>
      {mode !== "off" && (
        <label className="faint small">
          每
          <select value={INTERVALS.includes(every) ? every : 60} onChange={(e) => save(mode, Number(e.target.value))}>
            {INTERVALS.map((n) => <option key={n} value={n}>{n}</option>)}
          </select>
          分钟
        </label>
      )}
      {err && <span className="error small">{err}</span>}
    </div>
  );
}

/** Subfolders of Downloads: undecided ones as a question, decided ones as one line each. */
function Folders(props: { folders: OrganizeFolder[]; onChoose: (f: OrganizeFolder, c: FolderChoice | null) => void }) {
  const open = props.folders.filter((f) => f.choice === null);
  const decided = props.folders.filter((f) => f.choice !== null);
  if (props.folders.length === 0) return null;
  return (
    <section className="org-group">
      {open.length > 0 && (
        <>
          <header className="org-head">
            <h3>子文件夹 <span className="faint tabular">{count(open.length)}</span></h3>
          </header>
          <p className="faint small org-note">子文件夹是你自己分好的组，先问一次：里面的论文要逐个整理进论文库，还是整个文件夹不管？</p>
          <ul>
            {open.map((f) => (
              <li key={f.path} className="org-folder">
                <span className="org-main">
                  <span className="org-title">{f.name}</span>
                  <span className="org-meta">{count(f.papers)} 篇论文库里还没有，共 {count(f.pdfs)} 个 PDF</span>
                </span>
                <span className="org-folder-acts">
                  <button onClick={() => props.onChoose(f, "each")}>逐个整理</button>
                  <button onClick={() => props.onChoose(f, "ignore")}>不管</button>
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
      {decided.length > 0 && (
        <p className="faint small org-note">
          {decided.map((f, i) => (
            <span key={f.path}>
              {i > 0 && "；"}「{f.name}」{f.choice === "each" ? "逐个整理" : "不管"}
              <button className="link" onClick={() => props.onChoose(f, null)}>改</button>
            </span>
          ))}
        </p>
      )}
    </section>
  );
}

function ItemRow(props: { item: OrganizeItem; root: string | null; home: string | null; on: boolean; toggle: () => void }) {
  const { item: i } = props;
  const w = i.work;
  return (
    <li className={`org-item${props.on ? " on" : ""}`}>
      <label>
        <input type="checkbox" checked={props.on} onChange={props.toggle} />
        <span className="org-main">
          <span className="org-title">{w.title}</span>
          <span className="org-meta">
            {bookKind(w.work_type) && <span className="work-kind">{bookKind(w.work_type)}</span>}
            {authorLine(w)}
            {w.year ? `，${w.year}` : ""}
            {!i.verified && i.action === "move" && <span className="org-flag" title="这条记录没和 PDF 首页核对过">未核对</span>}
          </span>
          <span className="org-path">
            <span className="faint">{i.file_name}</span>
            {i.action === "move" ? (
              <>
                <span className="org-arrow" aria-label="移到"> → </span>
                <span>{i.to_path ? under(props.root, i.to_path) : "论文库"}</span>
              </>
            ) : (
              <span className="faint">，论文库里已有：{i.library_copy ? splitPath(i.library_copy, props.home).name : ""}</span>
            )}
          </span>
        </span>
      </label>
    </li>
  );
}

export function OrganizeView(props: { status: LibraryStatus; home: string | null }) {
  const [plan, setPlan] = useState<OrganizePlan | null>(null);
  const [recent, setRecent] = useState<OrganizedMove[]>([]);
  const [error, setError] = useState<string | null>(null);
  // Paths ticked; moves start ticked, trashes do not.
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<OrganizeResult | null>(null);

  const load = useCallback(() => {
    Promise.all([api.organizePlan(), api.organizeRecent()]).then(
      ([p, r]) => {
        setPlan(p);
        setRecent(r);
        setError(null);
        setPicked(new Set(p.items.filter((i) => i.action === "move").map((i) => i.path)));
      },
      (e) => setError(errText(e)),
    );
  }, []);
  useEffect(() => {
    load();
  }, [load, props.status.tick]);

  const moves = useMemo(() => plan?.items.filter((i) => i.action === "move") ?? [], [plan]);
  const trashes = useMemo(() => plan?.items.filter((i) => i.action === "trash") ?? [], [plan]);
  const nMove = moves.filter((i) => picked.has(i.path)).length;
  const nTrash = trashes.filter((i) => picked.has(i.path)).length;

  const toggle = (path: string) =>
    setPicked((s) => {
      const n = new Set(s);
      if (n.has(path)) n.delete(path);
      else n.add(path);
      return n;
    });
  const setAll = (items: OrganizeItem[], on: boolean) =>
    setPicked((s) => {
      const n = new Set(s);
      for (const i of items) {
        if (on) n.add(i.path);
        else n.delete(i.path);
      }
      return n;
    });

  const apply = () => {
    setBusy(true);
    api
      .organizeApply([...picked])
      .then(
        (r) => {
          setResult(r);
          props.status.changed();
        },
        (e) => setError(errText(e)),
      )
      .finally(() => setBusy(false));
  };
  const choose = (f: OrganizeFolder, c: FolderChoice | null) => {
    api.organizeSetFolder(f.path, c).then(
      () => props.status.changed(),
      (e) => setError(errText(e)),
    );
  };
  const undoOne = (m: OrganizedMove) => {
    api.organizeUndo(m.move_id).then(
      () => props.status.changed(),
      (e) => setError(errText(e)),
    );
  };

  const root = plan?.library_root ?? null;
  const action = [nMove && `${nMove} 个移进论文库`, nTrash && `${nTrash} 个移到废纸篓`].filter(Boolean).join("，");

  let body;
  if (error && !plan) {
    body = <div className="empty"><p className="error">{error}</p></div>;
  } else if (!plan) {
    body = <div className="list-pending" />;
  } else if (!root) {
    body = (
      <div className="empty">
        <h2>还没选论文库目录</h2>
        <p className="muted">在设置里选好论文库放在哪里，才能把论文从下载文件夹移过去。</p>
      </div>
    );
  } else if (plan.items.length === 0 && plan.folders.every((f) => f.choice !== null)) {
    body = (
      <div className="empty">
        <h2>下载文件夹里没有要整理的论文</h2>
        <p className="muted">
          {plan.unrecognized > 0 ? `另外 ${count(plan.unrecognized)} 个 PDF 没认出是论文或书，不动。` : "认出的论文都已经在论文库里。"}
          {plan.settling > 0 ? ` ${count(plan.settling)} 个刚下载或还没扫描，下次再看。` : ""}
        </p>
      </div>
    );
  } else {
    body = (
      <div className="org">
        <Folders folders={plan.folders} onChoose={choose} />
        {moves.length > 0 && (
          <section className="org-group">
            <header className="org-head">
              <h3>移进论文库 <span className="faint tabular">{count(moves.length)}</span></h3>
              <button className="link" onClick={() => setAll(moves, nMove < moves.length)}>{nMove < moves.length ? "全选" : "全不选"}</button>
            </header>
            <ul>
              {moves.map((i) => (
                <ItemRow key={i.path} item={i} root={root} home={props.home} on={picked.has(i.path)} toggle={() => toggle(i.path)} />
              ))}
            </ul>
          </section>
        )}
        {trashes.length > 0 && (
          <section className="org-group">
            <header className="org-head">
              <h3>论文库里已经有一份 <span className="faint tabular">{count(trashes.length)}</span></h3>
              <button className="link" onClick={() => setAll(trashes, nTrash < trashes.length)}>{nTrash < trashes.length ? "全选" : "全不选"}</button>
            </header>
            <p className="faint small org-note">勾上的会移到废纸篓（可以撤销，也能在废纸篓里放回原处）。默认不勾。</p>
            <ul>
              {trashes.map((i) => (
                <ItemRow key={i.path} item={i} root={root} home={props.home} on={picked.has(i.path)} toggle={() => toggle(i.path)} />
              ))}
            </ul>
          </section>
        )}
        {(plan.unrecognized > 0 || plan.settling > 0) && (
          <p className="faint small org-note">
            {plan.unrecognized > 0 && `没认出是论文或书的 ${count(plan.unrecognized)} 个不动。`}
            {plan.settling > 0 && `${count(plan.settling)} 个刚下载或还没扫描，下次再看。`}
            {plan.folders.some((f) => f.choice === "ignore") && "选了「不管」的子文件夹不动。"}
          </p>
        )}
      </div>
    );
  }

  return (
    <section className="library">
      <header className="library-head">
        <div className="library-title">
          <h2>下载整理</h2>
          {plan && <span className="faint">{splitPath(plan.folder, props.home).name || plan.folder}{root ? ` → ${splitPath(root, props.home).name}` : ""}</span>}
        </div>
        <Schedule />
      </header>
      <p className="view-lede muted">
        认出的论文和书移进论文库，按「年份/作者年份-标题」命名；原来的文件名记在库里，搜得到。勾选后点执行才会动，每一步都能撤销。
      </p>
      {body}
      {recent.length > 0 && (
        <details className="org-recent">
          <summary>最近整理过的 <span className="faint tabular">{count(recent.length)}</span></summary>
          <ul>
            {recent.map((m) => (
              <li key={m.move_id}>
                <span className="org-path" title={`${m.from_path} → ${m.to_path}`}>
                  <span>{splitPath(m.from_path, props.home).name}</span>
                  <span className="faint">{m.kind === "trash" ? " 移到了废纸篓" : ` → ${under(root, m.to_path)}`}</span>
                </span>
                <span className="faint small">{when(m.at)}</span>
                <button className="act" onClick={() => undoOne(m)}>撤销</button>
              </li>
            ))}
          </ul>
        </details>
      )}
      <footer className="library-foot">
        {error && plan ? (
          <span className="error">{error}</span>
        ) : result ? (
          <span className={result.failed.length ? "error" : "muted"}>
            {result.done.length > 0 && `完成 ${result.done.length} 个`}
            {result.failed.length > 0 && `${result.done.length ? "，" : ""}${result.failed.length} 个没成功：${result.failed[0].error}`}
          </span>
        ) : (
          <span className="muted">{action ? `已选：${action}` : "没有选中的"}</span>
        )}
        <button className="primary" disabled={busy || !action || !root} onClick={apply}>
          {busy ? "正在整理…" : "执行"}
        </button>
      </footer>
    </section>
  );
}

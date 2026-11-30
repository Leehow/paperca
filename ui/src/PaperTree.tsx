// The sidebar's paper tree: year, then discipline, then sub-field, then titles; or, grouped
// by field, discipline, then sub-field, then titles (newest first). Filterable by title or
// author. Clicking a title opens it in a tab (or brings its tab to the front).
// A work with no classification yet sits under 「未分类」.

import { useEffect, useMemo, useState } from "react";
import { api, errText, type WorkField, type WorkSummary } from "./api";
import { authorLine } from "./format";
import { openWork, paperTabs, type ReaderState } from "./works";

const PAGE = 500;
const UNCLASSIFIED = "未分类";

async function allWorks(): Promise<WorkSummary[]> {
  const out: WorkSummary[] = [];
  for (;;) {
    const p = await api.listWorks(out.length, PAGE, "year_desc");
    out.push(...p.items);
    if (!p.items.length || out.length >= p.total) return out;
  }
}

function useAllWorks(tick: number) {
  const [works, setWorks] = useState<WorkSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    allWorks().then(
      (w) => live && (setWorks(w), setError(null)),
      (e) => live && setError(errText(e)),
    );
    return () => {
      live = false;
    };
  }, [tick]);
  return { works, error };
}

function useFields(tick: number) {
  const [fields, setFields] = useState<WorkField[] | null>(null);
  useEffect(() => {
    let live = true;
    api.workFields().then(
      (f) => live && setFields(f),
      () => live && setFields([]),
    );
    return () => {
      live = false;
    };
  }, [tick]);
  return fields;
}

type SubNode = { subfield: string; works: WorkSummary[] };
type DiscNode = { discipline: string; count: number; direct: WorkSummary[]; subs: SubNode[] };
type YearNode = { year: string; count: number; discs: DiscNode[] };

/** How the tree groups papers: by year first, or by field only. */
export type TreeGrouping = "year" | "field";

function byCountThenName(a: { count: number; name: string }, b: { count: number; name: string }) {
  return b.count - a.count || a.name.localeCompare(b.name, "zh-Hans-CN");
}

const matching = (works: WorkSummary[], filter: string) => {
  const f = filter.trim().toLowerCase();
  return f ? works.filter((w) => w.title.toLowerCase().includes(f) || (w.first_author ?? "").toLowerCase().includes(f)) : works;
};

function buildTree(works: WorkSummary[], fields: WorkField[], filter: string): YearNode[] {
  const fieldOf = new Map(fields.map((x) => [x.work_id, x]));
  const years = new Map<string, WorkSummary[]>();
  for (const w of matching(works, filter)) {
    const y = w.year ? String(w.year) : "年份不详";
    const list = years.get(y);
    if (list) list.push(w);
    else years.set(y, [w]);
  }
  return [...years].map(([year, ws]) => ({ year, count: ws.length, discs: discsOf(ws, fieldOf) }));
}

/** Discipline → sub-field → works, the biggest first, 「未分类」 last. */
function discsOf(ws: WorkSummary[], fieldOf: Map<number, WorkField>): DiscNode[] {
  const discs = new Map<string, Map<string, WorkSummary[]>>();
  for (const w of ws) {
    const field = fieldOf.get(w.id);
    const discipline = field?.discipline || UNCLASSIFIED;
    const subfield = field?.subfield ?? "";
    let subs = discs.get(discipline);
    if (!subs) discs.set(discipline, (subs = new Map()));
    const bucket = subs.get(subfield);
    if (bucket) bucket.push(w);
    else subs.set(subfield, [w]);
  }
  const nodes: DiscNode[] = [...discs].map(([discipline, subs]) => {
    const direct = subs.get("") ?? [];
    const named: SubNode[] = [...subs]
      .filter(([name]) => name !== "")
      .map(([subfield, items]) => ({ subfield, works: items }));
    named.sort((a, b) => byCountThenName({ count: a.works.length, name: a.subfield }, { count: b.works.length, name: b.subfield }));
    const count = [...subs.values()].reduce((n, items) => n + items.length, 0);
    return { discipline, count, direct, subs: named };
  });
  nodes.sort((a, b) => {
    if (a.discipline === UNCLASSIFIED) return 1;
    if (b.discipline === UNCLASSIFIED) return -1;
    return byCountThenName({ count: a.count, name: a.discipline }, { count: b.count, name: b.discipline });
  });
  return nodes;
}

function Row(props: { className?: string; label: string; count: number; open: boolean; onToggle: () => void }) {
  return (
    <button className={`tree-year${props.className ? ` ${props.className}` : ""}`} aria-expanded={props.open} onClick={props.onToggle}>
      <span>{props.label}</span>
      <span className="count">{props.count}</span>
    </button>
  );
}

export function PaperTree(props: { state: ReaderState; tick: number; by: TreeGrouping; onTitles?: (m: Map<number, string>) => void }) {
  const tabs = paperTabs(props.state);
  const { active } = props.state;
  const { works, error } = useAllWorks(props.tick);
  const fields = useFields(props.tick);
  const [filter, setFilter] = useState("");
  const [folds, setFolds] = useState<Record<string, boolean>>({});
  const [flash, setFlash] = useState<string | null>(null);

  const byId = useMemo(() => new Map((works ?? []).map((w) => [w.id, w])), [works]);
  const { onTitles } = props;
  useEffect(() => {
    onTitles?.(new Map([...byId].map(([id, w]) => [id, w.title])));
  }, [byId, onTitles]);
  const activeId = tabs.find((t) => t.key === active)?.id ?? null;
  const openIds = new Set(tabs.map((t) => t.id));

  const groups = useMemo(() => buildTree(works ?? [], fields ?? [], filter), [works, fields, filter]);
  const byField = useMemo(
    () => discsOf(matching(works ?? [], filter), new Map((fields ?? []).map((x) => [x.work_id, x]))),
    [works, fields, filter],
  );
  const filtering = filter.trim().length > 0;
  const activeWork = activeId !== null ? byId.get(activeId) : undefined;
  const activeField = activeWork ? (fields ?? []).find((f) => f.work_id === activeWork.id) : undefined;
  const activeYear = activeWork ? (activeWork.year ? String(activeWork.year) : "年份不详") : null;
  const activeDisc = activeWork ? (activeField?.discipline ?? UNCLASSIFIED) : null;
  const activeSub = activeField?.subfield ?? null;

  const shown = (key: string, fallback: boolean) => filtering || (folds[key] ?? fallback);
  // While filtering, every matching level stays open. A click must not be remembered as
  // collapsed, or clearing the box would shut the branch the user just looked at.
  const toggle = (key: string, open: boolean) => {
    if (filtering) return;
    setFolds((m) => ({ ...m, [key]: !open }));
  };

  const open = (id: number) => openWork(id).catch((e) => setFlash(errText(e)));

  useEffect(() => {
    if (!flash) return;
    const t = setTimeout(() => setFlash(null), 3500);
    return () => clearTimeout(t);
  }, [flash]);

  const item = (w: WorkSummary) => (
    <li key={w.id}>
      <button
        className={`tree-item${w.id === activeId ? " on" : ""}${openIds.has(w.id) ? " open" : ""}`}
        onClick={() => void open(w.id)}
        title={`${w.title}\n${authorLine(w)}`}
        aria-current={w.id === activeId ? "page" : undefined}
      >
        <span className="tree-title">{w.title}</span>
      </button>
    </li>
  );

  // A title list; in field mode a year divider sits above the first title of each year
  // (works come newest first; those with no year go last).
  const titles = (ws: WorkSummary[], dated: boolean) => {
    if (!dated) return ws.map(item);
    const yearOf = (w: WorkSummary) => (w.year ? String(w.year) : "年份不详");
    const ordered = [...ws.filter((w) => w.year), ...ws.filter((w) => !w.year)];
    return ordered.flatMap((w, i) => {
      const y = yearOf(w);
      return i > 0 && yearOf(ordered[i - 1]) === y
        ? [item(w)]
        : [
            <li key={`y:${y}`} className="tree-stamp" role="presentation">
              {y}
            </li>,
            item(w),
          ];
    });
  };

  // Discipline rows (and their sub-fields) under `scope`: a year, or the whole library ("").
  // `here`: the open paper is in this scope, so its branch starts open.
  const discs = (nodes: DiscNode[], scope: string, here: boolean) =>
    nodes.map((d) => {
      const dKey = `d:${scope}${d.discipline}`;
      const dOpen = shown(dKey, here && d.discipline === activeDisc);
      const unclassified = d.discipline === UNCLASSIFIED;
      return (
        <li key={d.discipline}>
          <Row
            className={unclassified ? "tree-disc tree-unclassified" : "tree-disc"}
            label={d.discipline}
            count={d.count}
            open={dOpen}
            onToggle={() => toggle(dKey, dOpen)}
          />
          {dOpen && (
            <ul className="tree-list">
              {titles(d.direct, props.by === "field")}
              {d.subs.map((s) => {
                const sKey = `s:${scope}${d.discipline}\0${s.subfield}`;
                const sOpen = shown(sKey, here && d.discipline === activeDisc && s.subfield === activeSub);
                return (
                  <li key={s.subfield}>
                    <Row className="tree-sub" label={s.subfield} count={s.works.length} open={sOpen} onToggle={() => toggle(sKey, sOpen)} />
                    {sOpen && <ul className="tree-list">{titles(s.works, props.by === "field")}</ul>}
                  </li>
                );
              })}
            </ul>
          )}
        </li>
      );
    });

  return (
    <section className="tree-section" aria-label="论文树">
      <input className="tree-filter" type="search" placeholder="筛选标题或作者" value={filter} onChange={(e) => setFilter(e.target.value)} spellCheck={false} aria-label="筛选论文" />
      <div className="tree-scroll">
        {error ? (
          <p className="error small">{error}</p>
        ) : !works || !fields ? (
          <p className="faint small">载入中…</p>
        ) : groups.length === 0 ? (
          <p className="faint small">{filter.trim() ? "没有匹配的论文" : "还没有论文"}</p>
        ) : (
          <ul className="tree">
            {props.by === "field"
              ? discs(byField, "", true)
              : groups.map((g) => {
                  const yKey = `y:${g.year}`;
                  const yOpen = shown(yKey, g.year === activeYear);
                  return (
                    <li key={g.year}>
                      <Row label={g.year} count={g.count} open={yOpen} onToggle={() => toggle(yKey, yOpen)} />
                      {yOpen && <ul className="tree-list">{discs(g.discs, `${g.year}\0`, g.year === activeYear)}</ul>}
                    </li>
                  );
                })}
          </ul>
        )}
      </div>
      {flash && <p className="error small">{flash}</p>}
    </section>
  );
}

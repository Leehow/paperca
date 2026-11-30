// Right-panel detail of one work: citation, identifiers, abstract, files and field provenance.

import { isRemote } from "./remote";
import { type ReactNode, useEffect, useState } from "react";
import { api, errText, type FoundPaper, type WorkDetail, type WorkGraph, type WorkSummary } from "./api";
import type { GraphFocus } from "./GraphView";
import { topicColor } from "./GraphView";
import { bookKind, bytes, copyText, count, fieldLabel, OPEN_DEFAULT, REVEAL, sourceLabel, splitPath, volumeLine } from "./format";
import { FigureGrid } from "./figures";
import { closeTab, forgetWorks, getWork, openWeb, openWork, webPage } from "./works";

const KIND_LABEL: Record<string, string> = {
  method: "方法", technique: "技术", instrument: "仪器", task: "任务", dataset: "数据", organism: "样本", material: "材料", other: "其他",
};

function MiniList(props: { works: WorkSummary[]; onSelect?: (id: number) => void }) {
  const [all, setAll] = useState(false);
  const shown = all ? props.works : props.works.slice(0, 4);
  return (
    <ul className="similar">
      {shown.map((w) => (
        <li key={w.id}>
          <button className="link similar-title" onClick={() => props.onSelect?.(w.id)} title={w.title}>{w.title}</button>
          <span className="faint small">{w.first_author ?? "作者不详"}{w.year ? `，${w.year}` : ""}</span>
        </li>
      ))}
      {props.works.length > 4 && !all && (
        <li><button className="link small" onClick={() => setAll(true)}>还有 {props.works.length - 4} 篇</button></li>
      )}
    </ul>
  );
}

/** What the knowledge graph knows: card, topic, concepts, citations within the library. */
function Relations(props: { id: number; onSelect?: (id: number) => void; onGraph?: (f: GraphFocus) => void }) {
  const [g, setG] = useState<WorkGraph | null>(null);
  useEffect(() => {
    let live = true;
    setG(null);
    api.workGraph(props.id).then((v) => live && setG(v), () => live && setG(null));
    return () => {
      live = false;
    };
  }, [props.id]);
  if (!g) return null;
  const empty = !g.card && !g.topic && g.concepts.length === 0 && g.cites.length === 0 && g.cited_by.length === 0;
  if (empty) return null;
  return (
    <>
      {g.card && (g.card.question || g.card.approach || (g.card.findings?.length ?? 0) > 0) && (
        <section className="detail-section">
          <h3>论文卡</h3>
          <dl className="card">
            {g.card.question && (<><dt>问题</dt><dd>{g.card.question}</dd></>)}
            {g.card.approach && (<><dt>方法</dt><dd>{g.card.approach}</dd></>)}
            {g.card.materials && (<><dt>材料</dt><dd>{g.card.materials}</dd></>)}
            {(g.card.findings?.length ?? 0) > 0 && (
              <><dt>结论</dt><dd><ul>{g.card.findings!.map((f, i) => <li key={i}>{f}</li>)}</ul></dd></>
            )}
          </dl>
          <p className="faint small">由大模型读摘要和开头几页写成，可能有错。</p>
        </section>
      )}
      <section className="detail-section">
        <h3>
          关系
          <button className="link small graph-jump" onClick={() => props.onGraph?.({ kind: "work", id: props.id })}>在图谱里看</button>
        </h3>
        {g.topic && (
          <p className="small">
            主题：
            <button className="link chip" onClick={() => props.onGraph?.({ kind: "topic", id: g.topic!.id })} title={g.topic.description ?? ""}>
              <i className="graph-dot" style={{ background: topicColor(g.topic.id) }} />{g.topic.name}
            </button>
          </p>
        )}
        {g.concepts.length > 0 && (
          <p className="chips">
            {g.concepts.map((c) => (
              <button
                key={c.id}
                className="chip"
                title={`${KIND_LABEL[c.kind ?? "other"] ?? ""}，库里 ${c.works} 篇`}
                onClick={() => props.onGraph?.({ kind: "concept", id: c.id, name: c.name })}
              >
                {c.name}
              </button>
            ))}
          </p>
        )}
        {g.cites.length > 0 && (<><h4 className="small muted">引用了库里的 {g.cites.length} 篇</h4><MiniList works={g.cites} onSelect={props.onSelect} /></>)}
        {g.cited_by.length > 0 && (<><h4 className="small muted">被库里 {g.cited_by.length} 篇引用</h4><MiniList works={g.cited_by} onSelect={props.onSelect} /></>)}
      </section>
    </>
  );
}

/** Papers most like this one by meaning; same-title versions first. Hidden without vectors. */
function Similar(props: { id: number; onSelect?: (id: number) => void }) {
  const [items, setItems] = useState<FoundPaper[] | null>(null);
  useEffect(() => {
    let live = true;
    setItems(null);
    api.similarWorks(props.id, 6).then(
      (v) => live && setItems(v),
      () => live && setItems([]),
    );
    return () => {
      live = false;
    };
  }, [props.id]);
  if (!items || items.length === 0) return null;
  return (
    <section className="detail-section">
      <h3>相似论文</h3>
      <ul className="similar">
        {items.map((p) => (
          <li key={p.work.id}>
            <button className="link similar-title" onClick={() => props.onSelect?.(p.work.id)} title={p.work.title}>
              {p.work.title}
            </button>
            <span className="faint small">
              {p.work.first_author ?? "作者不详"}{p.work.year ? `，${p.work.year}` : ""}
              {p.why && <span className="similar-why">。{p.why}</span>}
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}

export function WorkPanel(props: {
  id: number;
  tick: number;
  home: string | null;
  onSelect?: (id: number) => void;
  onGraph?: (f: GraphFocus) => void;
  /** The user said it is not a paper: it left the library. */
  onDismissed?: () => void;
}) {
  const { id, tick } = props;
  const [work, setWork] = useState<WorkDetail | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setError(null);
    // Short delay so holding ↓ through the list does not fetch every row it passes.
    const t = setTimeout(() => {
      getWork(id).then(
        (w) => live && setWork(w),
        (e) => live && setError(errText(e)),
      );
    }, 60);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [id, tick]);

  if (error) return <div className="detail"><p className="error">{error}</p></div>;
  if (!work) return <div className="detail" aria-busy />;
  // Keep the previous paper on screen (dimmed) until the next one arrives, instead of flashing blank.
  return (
    <div className={work.id === id ? "" : "stale"} aria-busy={work.id !== id}>
      <Detail
        work={work}
        home={props.home}
        onDismissed={props.onDismissed}
        extra={
          <>
            <Relations id={work.id} onSelect={props.onSelect} onGraph={props.onGraph} />
            <Similar id={work.id} onSelect={props.onSelect} />
          </>
        }
      />
    </div>
  );
}

/** 学科 › 子领域, and a way to change it (the user's choice is kept by later runs). */
function FieldLine(props: { workId: number }) {
  const [field, setField] = useState<{ discipline: string; subfield: string } | null>(null);
  const [edit, setEdit] = useState<{ discipline: string; subfield: string } | null>(null);
  const [choices, setChoices] = useState<[string, string[]][]>([]);
  const [error, setError] = useState<string | null>(null);
  const load = () =>
    api.workFields().then((all) => setField(all.find((f) => f.work_id === props.workId) ?? null), () => {});
  useEffect(() => {
    setEdit(null);
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.workId]);
  const start = () => {
    setError(null);
    void api.fieldChoices().then(setChoices, () => {});
    setEdit({ discipline: field?.discipline ?? "生物学", subfield: field?.subfield === "未分类" ? "" : field?.subfield ?? "" });
  };
  const save = () => {
    if (!edit) return;
    api.setWorkField(props.workId, edit.discipline, edit.subfield.trim()).then(
      () => {
        setEdit(null);
        void load();
      },
      (e) => setError(errText(e)),
    );
  };
  if (edit) {
    const subs = choices.find(([d]) => d === edit.discipline)?.[1] ?? [];
    return (
      <form className="field-edit small" onSubmit={(e) => { e.preventDefault(); save(); }}>
        <select value={edit.discipline} onChange={(e) => setEdit({ ...edit, discipline: e.target.value })} aria-label="学科">
          {(choices.length ? choices.map(([d]) => d) : [edit.discipline]).map((d) => <option key={d}>{d}</option>)}
        </select>
        <input list={`subs-${props.workId}`} value={edit.subfield} placeholder="子领域" aria-label="子领域" onChange={(e) => setEdit({ ...edit, subfield: e.target.value })} />
        <datalist id={`subs-${props.workId}`}>{subs.map((x) => <option key={x} value={x} />)}</datalist>
        <button type="submit" className="link small">保存</button>
        <button type="button" className="link small" onClick={() => setEdit(null)}>取消</button>
        {error && <span className="error">{error}</span>}
      </form>
    );
  }
  return (
    <p className="field-line small">
      {field ? <>{field.discipline} › {field.subfield}</> : <span className="faint">还没分学科</span>}
      <button className="link small" onClick={start}>改</button>
    </p>
  );
}

/** 「这不是论文」: it leaves the library; its files stay where they are and are not collected again. */
function NotAPaper(props: { work: WorkDetail; onDismissed?: () => void }) {
  const [asking, setAsking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const go = () =>
    api.dismissWork(props.work.id).then(
      () => {
        closeTab(`w${props.work.id}`);
        forgetWorks();
        props.onDismissed?.();
      },
      (e) => setError(errText(e)),
    );
  return (
    <p className="not-a-paper small">
      {asking ? (
        <>
          移出论文库？文件留在原处，以后也不再收录。
          <button className="link small danger" onClick={() => void go()}>移出</button>
          <button className="link small" onClick={() => setAsking(false)}>取消</button>
        </>
      ) : (
        <button className="link small faint" onClick={() => setAsking(true)}>这不是论文</button>
      )}
      {error && <span className="error"> {error}</span>}
    </p>
  );
}

function Detail(props: { work: WorkDetail; home: string | null; extra?: ReactNode; onDismissed?: () => void }) {
  const w = props.work;
  const [flash, setFlash] = useState<string | null>(null);
  const [longAbstract, setLongAbstract] = useState(false);

  useEffect(() => setLongAbstract(false), [w.id]);
  useEffect(() => {
    if (!flash) return;
    const t = setTimeout(() => setFlash(null), 2500);
    return () => clearTimeout(t);
  }, [flash]);

  const act = (p: Promise<void>) => p.catch((e) => setFlash(errText(e)));
  const vol = volumeLine(w);
  const ids: { label: string; value: string }[] = [];
  if (w.doi) ids.push({ label: "DOI", value: w.doi });
  if (w.arxiv_id) ids.push({ label: "arXiv", value: w.arxiv_id });
  if (w.pmid) ids.push({ label: "PMID", value: w.pmid });
  if (w.pmcid) ids.push({ label: "PMCID", value: w.pmcid });
  if (w.published_version_doi) ids.push({ label: "正式版 DOI", value: w.published_version_doi });
  for (const isbn of w.isbns) ids.push({ label: "ISBN", value: isbn });
  const kind = bookKind(w.work_type);
  const abstractLong = (w.abstract_text?.length ?? 0) > 520;
  // No external record: the title and authors were read off the PDF by the model.
  const fromModel = w.provenance.some((p) => p.field === "title" && p.source.toLowerCase() === "llm");

  return (
    <article className="detail" key={w.id}>
      <h1 className="detail-title">{w.title}</h1>
      {fromModel && (
        <p className="detail-note small">没有找到这篇的公开记录，标题、作者和年份是大模型从 PDF 开头几页读出来的，可能有错。</p>
      )}

      <p className="detail-authors">
        {w.authors.length
          ? w.authors.map((a, i) => (
              <span key={i} className="author">
                {a.display}
                {a.orcid && <abbr className="orcid" title={`ORCID ${a.orcid}`}>iD</abbr>}
                {i < w.authors.length - 1 && <span className="sep">, </span>}
              </span>
            ))
          : <span className="faint">作者不详</span>}
      </p>

      {kind === "书" ? (
        <p className="detail-cite">
          <span className="work-kind">书</span>
          {w.publisher ? <span>{w.publisher}</span> : <span className="faint">出版社不详</span>}
          {w.year && <span>{w.year}</span>}
          {w.series && <span>丛书 <cite>{w.series}</cite></span>}
        </p>
      ) : (
        <p className="detail-cite">
          {kind && <span className="work-kind">{kind}</span>}
          {w.venue ? <cite>{w.venue}</cite> : <span className="faint">{kind ? "书名不详" : "期刊不详"}</span>}
          {w.year && <span>{w.year}</span>}
          {vol && <span className="tabular">{vol}</span>}
          {kind && w.publisher && <span>{w.publisher}</span>}
        </p>
      )}

      {!w.verified && (
        <p className="unverified">
          <b>未经首页核对。</b>这条记录的标题没能和 PDF 首页对上，作者、期刊等信息可能属于另一篇。打开文件核对一下。
        </p>
      )}

      {(ids.length > 0 || w.cited_by_count !== null) && (
        <dl className="ids">
          {ids.map((x) => (
            <div key={`${x.label}${x.value}`}>
              <dt>{x.label}</dt>
              <dd>
                <button
                  className="copy"
                  title="点击复制"
                  onClick={() => act(copyText(x.value).then(() => setFlash(`已复制 ${x.label}`)))}
                >
                  {x.value}
                </button>
              </dd>
            </div>
          ))}
          {w.cited_by_count !== null && (
            <div>
              <dt>被引</dt>
              <dd className="tabular">{count(w.cited_by_count)} 次</dd>
            </div>
          )}
        </dl>
      )}
      <FieldLine workId={w.id} />
      {webPage(w) && (
        <p className="detail-web">
          <button className="link small" onClick={() => openWeb(webPage(w)!)}>打开论文网页</button>
        </p>
      )}

      <FigureGrid workId={w.id} />

      <section className="detail-section">
        <h3>摘要</h3>
        {w.abstract_text ? (
          <>
            <p className={`abstract${abstractLong && !longAbstract ? " clamped" : ""}`}>{w.abstract_text}</p>
            {abstractLong && (
              <button className="link more" onClick={() => setLongAbstract((v) => !v)}>
                {longAbstract ? "收起" : "展开全文"}
              </button>
            )}
          </>
        ) : (
          <p className="faint">元数据来源没有提供摘要。</p>
        )}
      </section>

      <section className="detail-section">
        <h3>文件</h3>
        <ul className="files">
          {w.files.map((f) => {
            const { dir, name } = splitPath(f.path, props.home);
            return (
              <li key={f.path} className={f.present ? "" : "gone"}>
                <div className="file-name" title={f.path}>
                  <span className="name">{name}</span>
                  <span className="dir">{dir}</span>
                </div>
                <div className="file-actions">
                  {f.present ? (
                    <>
                      <span className="faint small tabular">{bytes(f.size)}</span>
                      <button className="act read" onClick={() => act(openWork(w.id, undefined, f.sha256))}>在应用里读</button>
                      {!isRemote && <button className="act" onClick={() => act(api.openPath(f.path))}>{OPEN_DEFAULT}</button>}
                      {!isRemote && <button className="act" onClick={() => act(api.revealPath(f.path))}>{REVEAL}</button>}
                    </>
                  ) : (
                    <span className="faint small">已不在这个位置</span>
                  )}
                </div>
              </li>
            );
          })}
          {w.files.length === 0 && <li className="faint">没有关联的文件</li>}
        </ul>
      </section>

      {props.extra}
      <NotAPaper work={w} onDismissed={props.onDismissed} />

      {w.provenance.length > 0 && (
        <details className="provenance">
          <summary>来源</summary>
          <table>
            <tbody>
              {w.provenance.map((p, i) => (
                <tr key={i}>
                  <th>{fieldLabel(p.field)}</th>
                  <td>{sourceLabel(p.source)}</td>
                  <td className="tabular faint">{p.confidence === null ? "" : `可信度 ${Math.round(p.confidence * 100)}%`}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </details>
      )}

      <p className={`detail-flash${flash ? " show" : ""}`} role="status">{flash}</p>
    </article>
  );
}

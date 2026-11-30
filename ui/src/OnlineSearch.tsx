// Searching the scholarly literature online from the library's search box, for the paper the
// library does not have. Only runs when asked (`api.searchOnline`, the assistant's
// `search_online`); a hit opens in a built-in browser tab, or as the library's own copy.

import { api, errText, type OnlineHit, type OnlineResult } from "./api";
import { openWeb, openWork } from "./works";

const LIMIT = 20;

export type OnlineState = { query: string } & (
  | { state: "running" }
  | { state: "done"; result: OnlineResult }
  | { state: "error"; error: string }
);

/** Run the search for `query`; `set` is told each state (the caller drops superseded ones). */
export function runOnline(query: string, set: (s: OnlineState) => void) {
  set({ query, state: "running" });
  api.searchOnline(query, LIMIT).then(
    (result) => set({ query, state: "done", result }),
    (e) => set({ query, state: "error", error: errText(e) }),
  );
}

/** The quiet 「在网上搜」 action. */
export function OnlineAsk(props: { query: string; onAsk: () => void }) {
  return (
    <div className="online-ask">
      <button className="link" onClick={props.onAsk}>在网上搜「{props.query}」</button>
    </div>
  );
}

function authorsOf(h: OnlineHit): string {
  if (h.authors.length === 0) return "";
  return h.authors.length > 1 ? `${h.authors[0]} 等` : h.authors[0];
}

export function OnlineView(props: { online: OnlineState; onRetry: () => void; onBack: () => void; onFlash: (m: string) => void }) {
  const { online } = props;
  const head = (
    <div className="online-head">
      <span className="muted">网上检索「{online.query}」</span>
      <button className="link" onClick={props.onBack}>回到论文库</button>
    </div>
  );
  if (online.state === "running") {
    return (
      <div className="online-view">
        {head}
        <div className="find-pending" aria-live="polite">
          <p>正在上网检索…</p>
          <p className="faint small">同时问 Semantic Scholar、OpenAlex、PubMed 等，最多等 25 秒。</p>
          <div className="scan-rule indeterminate" aria-hidden><i /></div>
        </div>
      </div>
    );
  }
  if (online.state === "error") {
    return (
      <div className="online-view">
        {head}
        <div className="empty">
          <h2>上网检索没有成功</h2>
          <p className="error">{online.error}</p>
          <div className="row"><button onClick={props.onRetry}>重试</button></div>
        </div>
      </div>
    );
  }
  const { hits, errors } = online.result;
  return (
    <div className="online-view">
      {head}
      {errors.length > 0 && (
        <p className="online-failed faint small">{errors.map(([src, why]) => `${src} 这次没查到（${why}）`).join("；")}</p>
      )}
      {hits.length === 0 ? (
        <div className="empty">
          <h2>网上也没有找到「{online.query}」</h2>
          <p className="muted">换成英文标题、作者的姓或 DOI 再试。</p>
        </div>
      ) : (
        <div className="find-results" role="list" aria-label="网上检索结果">
          {hits.map((h, i) => (
            <OnlineRow key={`${h.doi ?? h.title}${i}`} hit={h} onFlash={props.onFlash} />
          ))}
        </div>
      )}
    </div>
  );
}

function OnlineRow(props: { hit: OnlineHit; onFlash: (m: string) => void }) {
  const { hit: h } = props;
  const openOnline = () => h.best && openWeb(h.best.url);
  const openLibrary = () => {
    if (h.in_library !== null) openWork(h.in_library).catch((e) => props.onFlash(errText(e)));
  };
  const openAccess = h.links.some((l) => l.kind === "pdf" && l.open);
  const meta = [authorsOf(h), h.year ? String(h.year) : "", h.venue ?? ""].filter(Boolean);
  return (
    <div className="work found online-hit" role="listitem" title={h.title} onClick={h.in_library !== null ? openLibrary : openOnline}>
      <div className="work-main">
        <div className="work-title">{h.title}</div>
        <div className="work-meta">
          {meta.join(" · ")}
          {openAccess && <span className="work-kind online-oa">开放获取</span>}
        </div>
        {h.in_library !== null && <div className="work-why">库里已有这篇（DOI 相同）</div>}
      </div>
      <div className="work-side">
        {h.in_library !== null && (
          <button className="work-open" onClick={(e) => { e.stopPropagation(); openLibrary(); }}>打开库里的</button>
        )}
        {h.best && (
          <button className="work-open" onClick={(e) => { e.stopPropagation(); openOnline(); }} title={h.best.url}>
            {h.best.kind === "pdf" ? "打开 PDF" : "打开网页"}
          </button>
        )}
      </div>
    </div>
  );
}

// Fixed-row-height windowing plus a page cache that loads `Page<T>` slices on demand.
// Only the rows in view (plus a little overscan) are in the DOM, so thousands of rows stay cheap.

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Page } from "./api";

export function VirtualList(props: {
  count: number;
  /** One height for every row, or a function of the index (rows of different heights).
   *  Pass `layout` too, a value that changes whenever the answers of the function may. */
  rowHeight: number | ((index: number) => number);
  layout?: unknown;
  /** Index to keep in view (keyboard selection); scrolls only when it is outside the viewport. */
  activeIndex: number;
  renderRow: (index: number) => ReactNode;
  onRange?: (start: number, end: number) => void;
  className?: string;
  label?: string;
}) {
  const { count, rowHeight, activeIndex, renderRow, onRange, layout } = props;
  const ref = useRef<HTMLDivElement>(null);
  const [top, setTop] = useState(0);
  const [height, setHeight] = useState(600);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setHeight(el.clientHeight));
    ro.observe(el);
    setHeight(el.clientHeight);
    return () => ro.disconnect();
  }, []);

  // offsets[i] is where row i starts; offsets[count] is the whole height.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const offsets = useMemo(() => {
    const o = new Float64Array(count + 1);
    for (let i = 0; i < count; i++) o[i + 1] = o[i] + (typeof rowHeight === "number" ? rowHeight : rowHeight(i));
    return o;
  }, [count, typeof rowHeight === "number" ? rowHeight : layout]);
  /** The row at scroll position y. */
  const rowAt = (y: number) => {
    let lo = 0;
    let hi = count;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (offsets[mid + 1] <= y) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  };

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || activeIndex < 0 || activeIndex >= count) return;
    const y = offsets[activeIndex];
    const bottom = offsets[activeIndex + 1];
    if (y < el.scrollTop) el.scrollTop = y;
    else if (bottom > el.scrollTop + el.clientHeight) el.scrollTop = bottom - el.clientHeight;
  }, [activeIndex, offsets, count]);

  const overscan = 6;
  const start = Math.max(0, rowAt(top) - overscan);
  const end = Math.min(count, rowAt(top + height) + 1 + overscan);

  useEffect(() => {
    onRange?.(start, end);
  }, [start, end, onRange]);

  const rows: ReactNode[] = [];
  for (let i = start; i < end; i++) {
    rows.push(
      <div key={i} className="vrow" style={{ top: offsets[i], height: offsets[i + 1] - offsets[i] }}>
        {renderRow(i)}
      </div>,
    );
  }

  return (
    <div ref={ref} className={`vlist ${props.className ?? ""}`} role="listbox" aria-label={props.label} onScroll={(e) => setTop(e.currentTarget.scrollTop)}>
      <div style={{ height: offsets[count], position: "relative" }}>{rows}</div>
    </div>
  );
}

const PAGE = 100;

/**
 * Sparse cache of a paged query. `key` identifies the query; changing it starts over.
 * `refresh()` re-fetches the pages already loaded and swaps them in without blanking the list.
 */
export function usePaged<T>(key: string, fetch: (offset: number, limit: number) => Promise<Page<T>>) {
  const [state, setState] = useState<{ key: string; total: number | null; pages: Map<number, T[]>; error: string | null }>({
    key,
    total: null,
    pages: new Map(),
    error: null,
  });
  const fetchRef = useRef(fetch);
  fetchRef.current = fetch;
  const gen = useRef(0);
  const inflight = useRef(new Set<number>());
  const loaded = useRef(new Set<number>());

  const load = useCallback((p: number, g: number) => {
    inflight.current.add(p);
    fetchRef
      .current(p * PAGE, PAGE)
      .then((res) => {
        if (g !== gen.current) return;
        loaded.current.add(p);
        setState((s) => {
          const pages = new Map(s.pages);
          pages.set(p, res.items);
          return { ...s, total: res.total, pages, error: null };
        });
      })
      .catch((e) => {
        if (g !== gen.current) return;
        setState((s) => ({ ...s, total: s.total ?? 0, error: typeof e === "string" ? e : String(e?.message ?? e) }));
      })
      .finally(() => {
        if (g === gen.current) inflight.current.delete(p);
      });
  }, []);

  useEffect(() => {
    const g = ++gen.current;
    inflight.current = new Set();
    loaded.current = new Set();
    setState({ key, total: null, pages: new Map(), error: null });
    load(0, g);
  }, [key, load]);

  const ensure = useCallback(
    (start: number, end: number) => {
      for (let p = Math.floor(start / PAGE); p <= Math.floor(Math.max(start, end - 1) / PAGE); p++) {
        if (!loaded.current.has(p) && !inflight.current.has(p)) load(p, gen.current);
      }
    },
    [load],
  );

  const refresh = useCallback(() => {
    const g = gen.current;
    const want = loaded.current.size ? [...loaded.current] : [0];
    Promise.all(want.map((p) => fetchRef.current(p * PAGE, PAGE).then((r) => [p, r] as const)))
      .then((results) => {
        if (g !== gen.current) return;
        const pages = new Map<number, T[]>();
        let total = 0;
        for (const [p, r] of results) {
          pages.set(p, r.items);
          total = r.total;
        }
        loaded.current = new Set(pages.keys());
        setState((s) => ({ ...s, total, pages, error: null }));
      })
      .catch(() => {});
  }, []);

  const stale = state.key !== key;
  const get = (i: number): T | undefined => (stale ? undefined : state.pages.get(Math.floor(i / PAGE))?.[i % PAGE]);
  const indexWhere = (pred: (item: T) => boolean): number => {
    if (stale) return -1;
    for (const [p, items] of state.pages) {
      const k = items.findIndex(pred);
      if (k >= 0) return p * PAGE + k;
    }
    return -1;
  };
  return { total: stale ? null : state.total, error: stale ? null : state.error, pages: stale ? null : state.pages, get, ensure, refresh, indexWhere };
}

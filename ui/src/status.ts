// Library-wide live status: stats, scan progress, and a throttled "something changed" tick
// that list views use to refresh. Fed by the `pipeline-progress` and `library-changed` events.

import { useCallback, useEffect, useRef, useState } from "react";
import { api, errText, listen, type LibraryStats, type Progress } from "./api";
import { forgetWorks } from "./works";

export interface LibraryStatus {
  stats: LibraryStats | null;
  /** Live progress while a scan runs; the final done/error report lingers until the next scan. */
  progress: Progress | null;
  running: boolean;
  /** Increments (at most every ~1.5 s) after the backend commits new or updated works. */
  tick: number;
  error: string | null;
  startScan: () => Promise<void>;
  cancelScan: () => Promise<void>;
  /** Something outside a scan changed the library (files moved): reload stats, bump `tick`. */
  changed: () => void;
}

const THROTTLE_MS = 1500;

export function useLibraryStatus(): LibraryStatus {
  const [stats, setStats] = useState<LibraryStats | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [tick, setTick] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const last = useRef(0);
  const pending = useRef<number | null>(null);

  const loadStats = useCallback(() => {
    api.libraryStats().then(setStats, (e) => setError(errText(e)));
  }, []);

  const bump = useCallback(() => {
    if (pending.current !== null) return;
    const wait = Math.max(0, last.current + THROTTLE_MS - Date.now());
    pending.current = window.setTimeout(() => {
      pending.current = null;
      last.current = Date.now();
      forgetWorks();
      setTick((t) => t + 1);
      loadStats();
    }, wait);
  }, [loadStats]);

  useEffect(() => {
    loadStats();
    const offProgress = listen<Progress>("pipeline-progress", (p) => {
      setProgress(p);
      if (p.stage === "done" || p.stage === "error") {
        loadStats();
        bump();
      }
    });
    const offChanged = listen<null>("library-changed", bump);
    return () => {
      offProgress();
      offChanged();
      if (pending.current !== null) clearTimeout(pending.current);
    };
  }, [loadStats, bump]);

  // Background runs (the Downloads check, embedding, fields, graph) hold the same flag but
  // send no progress and may end without a library-changed: re-read the stats until it clears.
  const silent = progress === null && !!stats?.running;
  useEffect(() => {
    if (!silent) return;
    const t = window.setInterval(loadStats, 3000);
    return () => clearInterval(t);
  }, [silent, loadStats]);

  const startScan = useCallback(async () => {
    setError(null);
    setProgress({ stage: "discover", done: 0, total: 0, message: null });
    try {
      await api.startScan();
    } catch (e) {
      setProgress(null);
      setError(errText(e));
    }
  }, []);

  const cancelScan = useCallback(async () => {
    try {
      await api.cancelScan();
    } catch (e) {
      setError(errText(e));
    }
  }, []);

  const live = progress !== null && progress.stage !== "done" && progress.stage !== "error";
  return { stats, progress, running: live || silent, tick, error, startScan, cancelScan, changed: bump };
}

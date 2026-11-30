// State of the iCloud download job, lifted to the main window so it survives switching views.
// Fed by `icloud-progress` and `icloud-finished`; the backend runs one job at a time.

import { useCallback, useEffect, useState } from "react";
import { api, errText, listen, type IcloudProgress, type IcloudSummary } from "./api";

export interface IcloudJob {
  /** Latest progress of the running job (or the error report that ended it). */
  progress: IcloudProgress | null;
  running: boolean;
  summary: IcloudSummary | null;
  error: string | null;
  start: (paths: string[]) => Promise<void>;
  cancel: () => Promise<void>;
  /** Hide the finished summary / error. */
  dismiss: () => void;
}

export function useIcloudJob(): IcloudJob {
  const [progress, setProgress] = useState<IcloudProgress | null>(null);
  const [running, setRunning] = useState(false);
  const [summary, setSummary] = useState<IcloudSummary | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const offProgress = listen<IcloudProgress>("icloud-progress", (p) => {
      if (p.stage === "error") {
        setError(p.current ?? "下载中断了");
        setRunning(false);
      } else if (p.stage !== "done") {
        setProgress(p);
      }
    });
    const offDone = listen<IcloudSummary>("icloud-finished", (s) => {
      setSummary(s);
      setRunning(false);
      setProgress(null);
    });
    return () => {
      offProgress();
      offDone();
    };
  }, []);

  const start = useCallback(async (paths: string[]) => {
    setError(null);
    setSummary(null);
    setProgress({ done: 0, total: paths.length, bytes_done: 0, bytes_total: 0, current: null, stage: "download" });
    setRunning(true);
    try {
      await api.downloadIcloud(paths);
    } catch (e) {
      setRunning(false);
      setProgress(null);
      setError(errText(e));
    }
  }, []);

  const cancel = useCallback(async () => {
    try {
      await api.cancelIcloud();
    } catch (e) {
      setError(errText(e));
    }
  }, []);

  const dismiss = useCallback(() => {
    setSummary(null);
    setError(null);
  }, []);

  return { progress, running, summary, error, start, cancel, dismiss };
}

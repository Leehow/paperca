import { useCallback, useEffect, useState } from "react";
import { api, errText, type OnboardingState, type Provider } from "./api";
import { Main } from "./MainScreen";
import { isRemote } from "./remote";
import { RemoteBanner } from "./RemoteBanner";
import { Settings } from "./Settings";
import { Wizard } from "./Wizard";

export function App() {
  const [state, setState] = useState<OnboardingState | null>(null);
  const [providers, setProviders] = useState<Provider[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const [settings, setSettings] = useState(false);

  const reload = useCallback(async () => {
    try {
      const [s, p] = await Promise.all([api.getOnboardingState(), api.listProviders()]);
      setState(s);
      setProviders(p);
      setError(null);
    } catch (e) {
      setError(errText(e));
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  if (error) return <div className="center">{isRemote && <RemoteBanner />}<p className="error">{error}</p>{isRemote && <p><button onClick={() => void reload()}>重试</button></p>}</div>;
  if (!state) return <div className="center">{isRemote && <RemoteBanner />}<p className="muted">载入中…</p></div>;
  // The first-run wizard picks folders and saves keys: that happens on the Mac.
  if (isRemote && !state.completed) return <div className="center"><p className="muted">先在 Mac 上的 Paperca 里完成首次设置。</p></div>;

  if (!state.completed || editing) {
    return (
      <Wizard
        state={state}
        providers={providers}
        onCancel={state.completed ? () => setEditing(false) : undefined}
        onDone={async () => {
          await reload();
          setEditing(false);
        }}
      />
    );
  }
  return (
    <>
      {isRemote && <RemoteBanner />}
      <Main state={state} providers={providers} onSettings={() => setSettings(true)} />
      {settings && <Settings state={state} providers={providers} onChanged={() => void reload()} onClose={() => setSettings(false)} />}
    </>
  );
}

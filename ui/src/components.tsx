import { useEffect, useState } from "react";
import { api, errText, type ModelEntry, type Provider } from "./api";

// Model lists are tiny and rarely change within a session; cache per provider.
const modelCache = new Map<string, ModelEntry[]>();

export async function loadModels(providerId: string, force = false): Promise<ModelEntry[]> {
  const hit = modelCache.get(providerId);
  if (hit && !force) return hit;
  const list = await api.listModels(providerId);
  modelCache.set(providerId, list);
  return list;
}

export function forgetModels(providerId: string) {
  modelCache.delete(providerId);
}

/** Password field that stores the key in the local .env key file; the key never comes back. */
export function KeyField(props: { provider: Provider; hasKey: boolean; onSaved: () => void }) {
  const { provider, hasKey, onSaved } = props;
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.saveApiKey(provider.id, value);
      setValue("");
      forgetModels(provider.id);
      onSaved();
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      {hasKey && <p className="notice">已保存 {provider.name} 的 key。要更换就再填一次。</p>}
      <div className="row">
        <input
          type="password"
          autoComplete="off"
          spellCheck={false}
          placeholder={provider.key_hint ? `${provider.key_hint}…` : "API key"}
          value={value}
          onChange={(e) => setValue(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && value.trim() && !busy && void save()}
        />
        <button className="primary" disabled={busy || !value.trim()} onClick={() => void save()}>
          {hasKey ? "更换" : "保存"}
        </button>
      </div>
      {error && <p className="error">{error}</p>}
    </div>
  );
}

/** Dropdown filled from the provider's /models, with a manual model-ID fallback. */
export function ModelPicker(props: {
  providerId: string;
  value: string;
  onChange: (model: string) => void;
}) {
  const { providerId, value, onChange } = props;
  const [models, setModels] = useState<ModelEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [manual, setManual] = useState(false);

  useEffect(() => {
    let live = true;
    setModels(null);
    setError(null);
    loadModels(providerId)
      .then((m) => live && setModels(m))
      .catch((e) => {
        if (!live) return;
        setError(errText(e));
        setManual(true);
        setModels([]);
      });
    return () => {
      live = false;
    };
  }, [providerId]);

  if (models === null) return <p className="muted">正在获取模型列表…</p>;
  return (
    <div className="stack">
      {!manual && models.length > 0 ? (
        <select value={value} onChange={(e) => onChange(e.target.value)}>
          <option value="">请选择模型</option>
          {value && !models.some((m) => m.id === value) && <option value={value}>{value}</option>}
          {models.map((m) => (
            <option key={m.id} value={m.id}>
              {m.id}
              {m.context_window ? `（${formatTokens(m.context_window)}）` : ""}
            </option>
          ))}
        </select>
      ) : (
        <input
          placeholder="模型 ID，例如 deepseek-v4.1-flash"
          value={value}
          spellCheck={false}
          onChange={(e) => onChange(e.target.value)}
        />
      )}
      {error && <p className="error small">无法列出模型：{error}。可以手填模型 ID。</p>}
      {models.length > 0 && (
        <label className="check small">
          <input type="checkbox" checked={manual} onChange={(e) => setManual(e.target.checked)} />
          手动填写模型 ID
        </label>
      )}
    </div>
  );
}

function formatTokens(n: number) {
  return n >= 1_000_000 ? `${+(n / 1_000_000).toFixed(1)}M 上下文` : `${Math.round(n / 1000)}K 上下文`;
}

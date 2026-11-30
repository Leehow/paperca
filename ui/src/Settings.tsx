// The settings window: model keys and roles, the literature search keys, the Codex / Grok
// command line tools (found on this Mac, on or off for the assistant, version and updates),
// the library folders, and remote use from a browser. Laid over the main screen; keys go into
// the local .env file and never come back to the UI. In the browser build (remote use) only
// what is safe from afar is offered: models and the assistant, no keys, folders or installs.

import { useEffect, useState, type ReactNode } from "react";
import {
  api,
  errText,
  listen,
  type AgentBackendInfo,
  type CliInfo,
  type CliLatest,
  type CliModel,
  type CustomProvider,
  type AgentChoice,
  type InboxMode,
  type OnboardingState,
  type Provider,
  type RemoteStatus,
  type StorageItem,
} from "./api";
import { agentEnabled, setAgentEnabled } from "./Agent";
import { bytes, joinPath, THIS_COMPUTER } from "./format";
import { ModelPicker, forgetModels } from "./components";
import { isRemote } from "./remote";
import { RESIZING } from "./resize";

type Section = "models" | "search" | "agents" | "library" | "storage" | "remote";

const SECTIONS: { id: Section; label: string }[] = isRemote
  ? [
      { id: "models", label: "模型" },
      { id: "agents", label: "助手" },
    ]
  : [
      { id: "models", label: "模型" },
      { id: "search", label: "学术检索" },
      { id: "agents", label: "助手" },
      { id: "library", label: "论文库" },
      { id: "storage", label: "存储" },
      { id: "remote", label: "远程访问" },
    ];

/** The literature search sources and what a key does for each. */
const SEARCH_SOURCES: { id: string; name: string; required: boolean; gives: string; signup: string }[] = [
  { id: "semantic-scholar", name: "Semantic Scholar", required: false, gives: "不用 key 时和所有人共用额度，常被限流；有 key 就有自己的额度。", signup: "https://www.semanticscholar.org/product/api" },
  { id: "openalex", name: "OpenAlex", required: false, gives: "不用 key 时每秒 10 次；免费 key 每秒 30 次，每天额度是原来的 10 倍。", signup: "https://help.openalex.org/how-to-use-the-api/rate-limits-and-authentication" },
  { id: "pubmed", name: "PubMed", required: false, gives: "不用 key 时每秒 3 次；有 key 每秒 10 次。", signup: "https://account.ncbi.nlm.nih.gov/settings/" },
  { id: "ieee", name: "IEEE Xplore", required: true, gives: "要有 key 才会搜。", signup: "https://developer.ieee.org/" },
  { id: "elsevier", name: "ScienceDirect", required: true, gives: "Elsevier 的 key，要有才会搜。", signup: "https://dev.elsevier.com/apikey/manage" },
];

const INBOX: { value: InboxMode; label: string }[] = [
  { value: "confirm", label: "先放收件箱，我确认后再移动" },
  { value: "auto", label: "认出是论文就直接移到论文库" },
  { value: "off", label: "不处理" },
];

const CLI_NAME = { codex: "Codex", grok: "Grok Build" } as const;

/** A key row: saved or not, a password field to save or replace, and remove. */
function KeyRow(props: {
  name: ReactNode;
  note?: ReactNode;
  saved: boolean;
  placeholder?: string;
  save: (key: string) => Promise<unknown>;
  remove: () => Promise<unknown>;
  extra?: ReactNode;
  /** The text of the button that removes the saved key. */
  removeLabel?: string;
  onChanged: () => void;
}) {
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const run = (f: () => Promise<unknown>) => {
    setBusy(true);
    setErr(null);
    f()
      .then(() => {
        setValue("");
        props.onChanged();
      }, (e) => setErr(errText(e)))
      .finally(() => setBusy(false));
  };
  return (
    <li className="set-row">
      <div className="set-row-head">
        <span className="set-name">{props.name}</span>
        <span className={props.saved ? "ok small" : "faint small"}>{props.saved ? "已保存 key" : "没有 key"}</span>
      </div>
      {props.note && <p className="faint small">{props.note}</p>}
      <div className="row">
        <input
          type="password"
          autoComplete="off"
          spellCheck={false}
          placeholder={props.saved ? "填新的 key 来更换" : (props.placeholder ?? "API key")}
          value={value}
          onChange={(e) => setValue(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && value.trim() && !busy && run(() => props.save(value))}
        />
        <button className="primary" disabled={busy || !value.trim()} onClick={() => run(() => props.save(value))}>
          {props.saved ? "更换" : "保存"}
        </button>
        {props.saved && (
          <button className="link small" disabled={busy} onClick={() => run(props.remove)}>{props.removeLabel ?? "删除"}</button>
        )}
      </div>
      {props.extra}
      {err && <p className="error small">{err}</p>}
    </li>
  );
}

function ModelsSection(props: { state: OnboardingState; providers: Provider[]; onChanged: () => void }) {
  const { state, providers } = props;
  const saved = new Set(state.providers_with_saved_key);
  const hasKey = (id: string) => !providers.find((p) => p.id === id)?.requires_key || saved.has(id);
  const builtin = providers.filter((p) => p.requires_key && !p.custom);
  return (
    <>
      <h2>模型</h2>
      <RoleLine role="agent" title="主模型" hint="对话、问答和需要推理的事。" state={state} providers={providers} hasKey={hasKey} onChanged={props.onChanged} />
      <RoleLine role="bulk" title="批量任务" hint="批量判断、抽取元数据，量大，可以用便宜的模型。" state={state} providers={providers} hasKey={hasKey} onChanged={props.onChanged} />
      <h3>供应商的 key</h3>
      {isRemote ? <p className="muted small">key 只能在 Mac 上的 Paperca 里改。</p> : <ul className="set-list">
        {builtin.map((p) => (
          <KeyRow
            key={p.id}
            name={p.name}
            note={p.id === "google" ? "也用来按意思搜索论文（向量）。" : undefined}
            saved={saved.has(p.id)}
            placeholder={p.key_hint ? `${p.key_hint}…` : undefined}
            save={(k) => api.saveApiKey(p.id, k).then(() => forgetModels(p.id))}
            remove={() => api.deleteApiKey(p.id).then(() => forgetModels(p.id))}
            onChanged={props.onChanged}
          />
        ))}
        <CustomProviders onChanged={props.onChanged} />
      </ul>}
    </>
  );
}

const IMAGE_INPUT: { value: CustomProvider["image_input"]; label: string }[] = [
  { value: "unknown", label: "不确定（照样发图，让对方回应）" },
  { value: "yes", label: "支持" },
  { value: "no", label: "不支持" },
];

/** The user-added OpenAI-compatible providers, each in a key row with 编辑 / 删除, and the add form. */
function CustomProviders(props: { onChanged: () => void }) {
  const [list, setList] = useState<CustomProvider[]>([]);
  const [editing, setEditing] = useState<string | "new" | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const reload = () => void api.listCustomProviders().then(setList, (e) => setErr(errText(e)));
  useEffect(reload, []);
  const changed = () => {
    reload();
    props.onChanged();
  };
  const remove = (id: string) => {
    setErr(null);
    api.deleteCustomProvider(id).then(
      () => {
        forgetModels(id);
        setRemoving(null);
        changed();
      },
      (e) => {
        setRemoving(null);
        setErr(errText(e));
      },
    );
  };
  return (
    <>
      {list.map((p) =>
        editing === p.id ? (
          <li key={p.id} className="set-row">
            <CustomProviderForm initial={p} onDone={() => { setEditing(null); changed(); }} onCancel={() => setEditing(null)} />
          </li>
        ) : (
          <KeyRow
            key={p.id}
            name={p.name}
            note={<>兼容 OpenAI：<code>{p.base_url}</code>{p.requires_key ? "" : "（不需要 key）"}</>}
            saved={p.has_key}
            removeLabel="删除 key"
            save={(k) => api.saveCustomProvider({ ...inputOf(p), api_key: k }).then(() => forgetModels(p.id))}
            remove={() => api.deleteApiKey(p.id).then(() => forgetModels(p.id))}
            onChanged={changed}
            extra={
              <div className="row">
                {removing === p.id ? (
                  <>
                    <span className="small">删除「{p.name}」和它的 key？</span>
                    <button className="primary" onClick={() => remove(p.id)}>确定删除</button>
                    <button className="link small" onClick={() => setRemoving(null)}>取消</button>
                  </>
                ) : (
                  <>
                    <button className="link small" onClick={() => { setErr(null); setEditing(p.id); }}>编辑</button>
                    <button className="link small" onClick={() => { setErr(null); setRemoving(p.id); }}>删除供应商</button>
                  </>
                )}
              </div>
            }
          />
        ),
      )}
      <li className="set-row">
        {editing === "new" ? (
          <CustomProviderForm onDone={() => { setEditing(null); changed(); }} onCancel={() => setEditing(null)} />
        ) : (
          <div className="row">
            <button onClick={() => { setErr(null); setEditing("new"); }}>添加兼容 OpenAI 的供应商</button>
            <span className="faint small">自建网关、第三方中转都行，可以加多个。</span>
          </div>
        )}
        {err && <p className="error small">{err}</p>}
      </li>
    </>
  );
}

function inputOf(p: CustomProvider) {
  return { id: p.id, name: p.name, base_url: p.base_url, requires_key: p.requires_key, image_input: p.image_input, models: p.models };
}

/** Add (no `initial`) or edit one provider; 获取模型 and 测试连接 work on the typed values before saving. */
function CustomProviderForm(props: { initial?: CustomProvider; onDone: () => void; onCancel: () => void }) {
  const { initial } = props;
  const [name, setName] = useState(initial?.name ?? "");
  const [baseUrl, setBaseUrl] = useState(initial?.base_url ?? "");
  const [apiKey, setApiKey] = useState("");
  const [requiresKey, setRequiresKey] = useState(initial?.requires_key ?? true);
  const [imageInput, setImageInput] = useState<CustomProvider["image_input"]>(initial?.image_input ?? "unknown");
  const [modelText, setModelText] = useState((initial?.models ?? []).join("\n"));
  const [busy, setBusy] = useState<"fetch" | "test" | "save" | null>(null);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const models = modelText.split(/[\n,]/).map((m) => m.trim()).filter(Boolean);
  const key = apiKey.trim() || null;
  const ready = name.trim() !== "" && baseUrl.trim() !== "";
  const fail = (e: unknown) => setMsg({ ok: false, text: errText(e) });
  const fetchModels = () => {
    setBusy("fetch");
    setMsg(null);
    api.fetchCustomModels(initial?.id ?? null, baseUrl, requiresKey, key).then(
      (l) => {
        setModelText(l.map((m) => m.id).join("\n"));
        setMsg({ ok: true, text: `取回 ${l.length} 个模型` });
      },
      fail,
    ).finally(() => setBusy(null));
  };
  const test = () => {
    setBusy("test");
    setMsg(null);
    api.probeCustomProvider(initial?.id ?? null, baseUrl, requiresKey, key, models[0]).then(
      (r) => setMsg(r.ok ? { ok: true, text: `能用：${models[0]}，${r.latency_ms} ms` } : { ok: false, text: r.error ?? "不通" }),
      fail,
    ).finally(() => setBusy(null));
  };
  const save = () => {
    setBusy("save");
    setMsg(null);
    api.saveCustomProvider({ id: initial?.id ?? null, name, base_url: baseUrl, requires_key: requiresKey, image_input: imageInput, models, api_key: key }).then(
      (p) => {
        forgetModels(p.id);
        props.onDone();
      },
      (e) => {
        fail(e);
        setBusy(null);
      },
    );
  };
  return (
    <div className="stack">
      <span className="set-name">{initial ? `编辑「${initial.name}」` : "添加兼容 OpenAI 的供应商"}</span>
      <input placeholder="名称，例如 公司网关" value={name} onChange={(e) => setName(e.target.value)} />
      <input placeholder="Base URL，例如 https://gateway.example.com/v1" spellCheck={false} value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} />
      <label className="check">
        <input type="checkbox" checked={requiresKey} onChange={(e) => setRequiresKey(e.target.checked)} />
        <span>需要 API key</span>
      </label>
      {requiresKey && (
        <input
          type="password"
          autoComplete="off"
          spellCheck={false}
          placeholder={initial?.has_key ? "不改就留空" : "API key"}
          value={apiKey}
          onChange={(e) => setApiKey(e.target.value)}
        />
      )}
      <div className="row">
        <span className="small">图片输入</span>
        <select value={imageInput} onChange={(e) => setImageInput(e.target.value as CustomProvider["image_input"])}>
          {IMAGE_INPUT.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
        </select>
      </div>
      <textarea
        rows={4}
        spellCheck={false}
        placeholder={"模型 ID，一行一个。留空就向供应商查询。"}
        value={modelText}
        onChange={(e) => setModelText(e.target.value)}
      />
      <div className="row">
        <button disabled={busy !== null || !baseUrl.trim()} onClick={fetchModels}>{busy === "fetch" ? "获取中…" : "获取模型"}</button>
        <button disabled={busy !== null || !baseUrl.trim() || models.length === 0} title={models.length === 0 ? "先填模型，或点「获取模型」" : undefined} onClick={test}>
          {busy === "test" ? "测试中…" : "测试连接"}
        </button>
        <button className="primary" disabled={busy !== null || !ready} onClick={save}>{busy === "save" ? "保存中…" : "保存"}</button>
        <button className="link small" disabled={busy !== null} onClick={props.onCancel}>取消</button>
      </div>
      {msg && <p className={msg.ok ? "ok small" : "error small"}>{msg.text}</p>}
    </div>
  );
}

function RoleLine(props: {
  role: "agent" | "bulk";
  title: string;
  hint: string;
  state: OnboardingState;
  providers: Provider[];
  hasKey: (id: string) => boolean;
  onChanged: () => void;
}) {
  const cur = props.state.roles[props.role];
  const [providerId, setProviderId] = useState(cur?.provider_id ?? props.providers[0]?.id ?? "");
  const [model, setModel] = useState(cur?.model ?? "");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const changed = providerId !== cur?.provider_id || model.trim() !== cur?.model;
  const save = () => {
    setBusy(true);
    setErr(null);
    api.setModelRole(props.role, providerId, model.trim()).then(props.onChanged, (e) => setErr(errText(e))).finally(() => setBusy(false));
  };
  return (
    <section className="set-role">
      <div className="set-row-head">
        <span className="set-name">{props.title}</span>
        <span className="faint small">{props.hint}</span>
      </div>
      <div className="row">
        <select value={providerId} onChange={(e) => { setProviderId(e.target.value); setModel(""); }}>
          {props.providers.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
      </div>
      {props.hasKey(providerId) ? (
        <ModelPicker providerId={providerId} value={model} onChange={setModel} />
      ) : (
        <p className="faint small">先在下面填这家供应商的 key。</p>
      )}
      {changed && model.trim() && (
        <div className="row">
          <button className="primary" disabled={busy} onClick={save}>{busy ? "保存中…" : "保存"}</button>
        </div>
      )}
      {err && <p className="error small">{err}</p>}
    </section>
  );
}

function SearchSection() {
  const [saved, setSaved] = useState<Set<string>>(new Set());
  const [probe, setProbe] = useState<Record<string, { busy: boolean; text?: string; ok?: boolean }>>({});
  const reload = () => void api.searchKeysSaved().then((l) => setSaved(new Set(l)), () => {});
  useEffect(reload, []);
  const test = (id: string) => {
    setProbe((p) => ({ ...p, [id]: { busy: true } }));
    const t0 = performance.now();
    api.probeSearchSource(id).then(
      (n) => setProbe((p) => ({ ...p, [id]: { busy: false, ok: true, text: `能用：搜到 ${n} 篇，${Math.round(performance.now() - t0)} ms` } })),
      (e) => setProbe((p) => ({ ...p, [id]: { busy: false, ok: false, text: errText(e) } })),
    );
  };
  return (
    <>
      <h2>学术检索</h2>
      <p className="muted small">助手上网找论文时会同时搜这些来源。前三个不填 key 也能用，填了更不容易被限流。</p>
      <ul className="set-list">
        {SEARCH_SOURCES.map((s) => {
          const usable = saved.has(s.id) || !s.required;
          const pr = probe[s.id];
          return (
            <KeyRow
              key={s.id}
              name={s.name}
              note={<>{s.gives} <button className="link small" onClick={() => void api.openUrl(s.signup)}>申请 key</button></>}
              saved={saved.has(s.id)}
              save={(k) => api.saveSearchKey(s.id, k)}
              remove={() => api.deleteApiKey(s.id)}
              onChanged={() => {
                setProbe((p) => ({ ...p, [s.id]: { busy: false } }));
                reload();
              }}
              extra={usable && (
                <p className="small">
                  <button className="link small" disabled={pr?.busy} onClick={() => test(s.id)}>{pr?.busy ? "测试中…" : "测试"}</button>{" "}
                  {pr?.text && <span className={pr.ok ? "ok" : "error"}>{pr.text}</span>}
                </p>
              )}
            />
          );
        })}
      </ul>
    </>
  );
}

/** Effort levels as the tools name them, in plain words. */
const EFFORT_NAME: Record<string, string> = {
  none: "不思考",
  minimal: "最少",
  low: "低",
  medium: "中",
  high: "高",
  xhigh: "很高",
  max: "最高",
  ultra: "最高（可分派子任务）",
};

/** Which model Codex / Grok answers with in Paperca (its own default unless chosen). */
function ModelPick(props: { backend: "codex" | "grok"; name: string; version: string | null }) {
  const { backend } = props;
  const [models, setModels] = useState<CliModel[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [choice, setChoice] = useState<AgentChoice>({ model: null, effort: null });
  const chosen = choice.model;
  const [saved, setSaved] = useState(false);
  useEffect(() => {
    let live = true;
    setModels(null);
    setError(null);
    api.agentModel(backend).then((c) => live && setChoice(c), () => {});
    api.cliModels(backend).then(
      (m) => live && setModels(m),
      (e) => live && (setModels([]), setError(errText(e))),
    );
    return () => {
      live = false;
    };
  }, [backend, props.version]);
  const own = models?.find((m) => m.default);
  const save = (c: AgentChoice) => {
    setChoice(c);
    setSaved(false);
    api.setAgentModel(backend, c).then(() => setSaved(true), (e) => setError(errText(e)));
  };
  const modelOf = (id: string | null) => (models ?? []).find((m) => m.id === (id ?? own?.id));
  // A new model keeps the effort only if it takes it.
  const pick = (v: string) => {
    const model = v || null;
    const takes = modelOf(model)?.efforts ?? [];
    save({ model, effort: choice.effort && takes.includes(choice.effort) ? choice.effort : null });
  };
  // A chosen model the tool no longer lists stays selectable, so it is not silently dropped.
  const listed = models ?? [];
  const options = chosen && !listed.some((m) => m.id === chosen) ? [...listed, { id: chosen, name: chosen, description: null, default: false, efforts: [], default_effort: null } as CliModel] : listed;
  const current = options.find((m) => m.id === (chosen ?? own?.id));
  const desc = current?.description;
  const efforts = current?.efforts ?? [];
  const effortOptions = choice.effort && !efforts.includes(choice.effort) ? [...efforts, choice.effort] : efforts;
  return (
    <div className="set-model">
      <label className="row small">
        <span>模型</span>
        <select value={chosen ?? ""} disabled={models === null} onChange={(e) => pick(e.target.value)}>
          <option value="">{models === null ? "正在读取…" : own ? `${props.name} 默认（${own.name}）` : `${props.name} 默认`}</option>
          {options.map((m) => (
            <option key={m.id} value={m.id}>{m.name}</option>
          ))}
        </select>
        {saved && <span className="ok">已保存，下一条消息起生效</span>}
      </label>
      {effortOptions.length > 0 && (
        <label className="row small">
          <span>思考强度</span>
          <select value={choice.effort ?? ""} onChange={(e) => save({ ...choice, effort: e.target.value || null })}>
            <option value="">{current?.default_effort ? `默认（${EFFORT_NAME[current.default_effort] ?? current.default_effort}）` : "默认"}</option>
            {effortOptions.map((e) => (
              <option key={e} value={e}>{EFFORT_NAME[e] ?? e}</option>
            ))}
          </select>
        </label>
      )}
      {desc && <p className="faint small">{desc}</p>}
      {error && <p className="error small">读取模型列表失败：{error}</p>}
    </div>
  );
}

function CliRow(props: { info: CliInfo; integration?: AgentBackendInfo; onChanged: () => void }) {
  const { info } = props;
  const name = CLI_NAME[info.id];
  const [on, setOn] = useState(agentEnabled(info.id));
  const [latest, setLatest] = useState<CliLatest | null>(null);
  const [busy, setBusy] = useState<"update" | "install" | null>(null);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);

  useEffect(() => {
    if (!info.path) return;
    let live = true;
    setLatest(null);
    api.cliLatest(info.id, info.version).then((l) => live && setLatest(l), (e) => live && setLatest({ latest: null, up_to_date: null, error: errText(e) }));
    return () => {
      live = false;
    };
  }, [info.id, info.path, info.version]);

  const update = () => {
    setBusy("update");
    setMsg(null);
    api.cliUpdate(info.id).then(
      (v) => {
        setMsg({ ok: true, text: v ? `已更新到 ${v}` : "更新完成" });
        props.onChanged();
      },
      (e) => setMsg({ ok: false, text: errText(e) }),
    ).finally(() => setBusy(null));
  };
  const integrate = (f: (b: "codex" | "grok") => Promise<void>) => {
    setBusy("install");
    setMsg(null);
    f(info.id).then(props.onChanged, (e) => setMsg({ ok: false, text: errText(e) })).finally(() => setBusy(null));
  };

  if (!info.path) {
    return (
      <li className="set-row">
        <div className="set-row-head">
          <span className="set-name">{name}</span>
          <span className="faint small">{THIS_COMPUTER}上没找到</span>
        </div>
        <p className="faint small">装好 <code>{info.id}</code> 命令后重新打开设置。</p>
      </li>
    );
  }
  return (
    <li className="set-row">
      <div className="set-row-head">
        <label className="check">
          <input type="checkbox" checked={on} onChange={(e) => { setOn(e.target.checked); setAgentEnabled(info.id, e.target.checked); }} />
          <span className="set-name">{name}</span>
        </label>
        <span className="small">
          {info.version ? `版本 ${info.version}` : "版本未知"}
          {latest === null ? <span className="faint">，正在查最新版本…</span>
            : latest.up_to_date ? <span className="ok">，已是最新</span>
            : latest.latest ? <span className="warn">，最新是 {latest.latest}</span>
            : <span className="faint">，查不到最新版本</span>}
        </span>
      </div>
      <p className="faint small"><code>{info.path}</code></p>
      <ModelPick backend={info.id} name={name} version={info.version} />
      {!isRemote && latest && latest.up_to_date === false && (
        <div className="row">
          <button disabled={busy !== null} onClick={update}>{busy === "update" ? "正在更新…" : `更新到 ${latest.latest}`}</button>
        </div>
      )}
      {!isRemote && props.integration && (
        <p className="faint small">
          {props.integration.installed
            ? <>你平时用的 {name} 也能查论文库了。 <button className="link small" disabled={busy !== null} onClick={() => integrate(api.agentUninstall)}>从 {name} 移除</button></>
            : <>想在平时的 {name} 会话里也查论文库，可以把 skill 和 MCP 服务器装进去。 <button className="link small" disabled={busy !== null} onClick={() => integrate(api.agentInstall)}>{busy === "install" ? "正在装…" : `装到 ${name}`}</button></>}
        </p>
      )}
      {latest?.error && <p className="faint small">查最新版本失败：{latest.error}</p>}
      {msg && <p className={msg.ok ? "ok small" : "error small"}>{msg.text}</p>}
    </li>
  );
}

function AgentsSection(props: { model: string }) {
  const [clis, setClis] = useState<CliInfo[] | null>(null);
  const [integrations, setIntegrations] = useState<AgentBackendInfo[]>([]);
  const reload = () => {
    void api.cliInfo().then(setClis, () => setClis([]));
    void api.agentBackends().then(setIntegrations, () => {});
  };
  useEffect(reload, []);
  return (
    <>
      <h2>助手</h2>
      <p className="muted small">勾选的会出现在助手的「由谁回答」里。Paperca 自带的助手一直可用（{props.model}）。</p>
      {clis === null ? (
        <p className="faint">正在找本机的命令行工具…</p>
      ) : (
        <ul className="set-list">
          {clis.map((c) => <CliRow key={c.id} info={c} integration={integrations.find((b) => b.id === c.id)} onChanged={reload} />)}
        </ul>
      )}
    </>
  );
}

function LibrarySection(props: { state: OnboardingState; onChanged: () => void }) {
  const { state } = props;
  const [root, setRoot] = useState(state.library_root ?? joinPath(state.home_dir, "Papers"));
  const [scan, setScan] = useState(state.scan_roots);
  const [inbox, setInbox] = useState<InboxMode>(state.inbox_mode);
  const [interval, setIntervalMinutes] = useState(state.inbox_check_interval_minutes);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const changed =
    root !== (state.library_root ?? "") ||
    scan.join("\n") !== state.scan_roots.join("\n") ||
    inbox !== state.inbox_mode ||
    interval !== state.inbox_check_interval_minutes;
  const valid = !!root.trim() && scan.length > 0 && (inbox === "off" || interval >= 5);
  const save = () => {
    setBusy(true);
    setMsg(null);
    api.setLibrarySettings(root.trim(), scan, inbox, interval).then(
      () => {
        setMsg({ ok: true, text: "已保存" });
        props.onChanged();
      },
      (e) => setMsg({ ok: false, text: errText(e) }),
    ).finally(() => setBusy(false));
  };
  return (
    <>
      <h2>论文库</h2>
      <section className="set-role">
        <span className="set-name">论文库目录</span>
        <p className="faint small">整理过的论文按年份和作者放在这里。</p>
        <div className="row">
          <input value={root} spellCheck={false} onChange={(e) => setRoot(e.target.value)} />
          <button onClick={async () => { const d = await api.pickFolder(root); if (d) setRoot(d); }}>选择…</button>
        </div>
      </section>
      <section className="set-role">
        <span className="set-name">扫描范围</span>
        <p className="faint small">这些目录里的 PDF 会被找出来，原地索引，不会搬动。</p>
        <ul className="paths">
          {scan.map((r) => (
            <li key={r}>
              <code>{r}</code>
              <button className="link small" onClick={() => setScan(scan.filter((x) => x !== r))}>移除</button>
            </li>
          ))}
        </ul>
        <div className="row">
          <button onClick={async () => { const d = await api.pickFolder(state.home_dir); if (d && !scan.includes(d)) setScan([...scan, d]); }}>添加目录…</button>
        </div>
      </section>
      <section className="set-role">
        <span className="set-name">下载文件夹里的新论文</span>
        {INBOX.map((o) => (
          <label key={o.value} className="check">
            <input type="radio" name="set-inbox" checked={inbox === o.value} onChange={() => setInbox(o.value)} />
            {o.label}
          </label>
        ))}
        {inbox !== "off" && (
          <label className="row small">
            <span>每</span>
            <input className="num" type="number" min={5} max={1440} value={interval} onChange={(e) => setIntervalMinutes(Number(e.target.value))} />
            <span>分钟检查一次（另有实时监听）</span>
          </label>
        )}
      </section>
      <div className="row">
        <button className="primary" disabled={!changed || !valid || busy} onClick={save}>{busy ? "保存中…" : "保存"}</button>
        {msg && <span className={msg.ok ? "ok small" : "error small"}>{msg.text}</span>}
      </div>
    </>
  );
}

/** What each part of the data directory is, and what can be done about its size. */
const STORAGE_ROWS: { id: StorageItem["id"]; name: string; note: string }[] = [
  { id: "models", name: "本地模型", note: "本地判别器。删掉要重新下载，不在这里删。" },
  { id: "web-cache", name: "网页缓存", note: "浏览器里看过的网页和在线 PDF。超过 500 MB 或 30 天没用的会自动清掉。" },
  { id: "parsed", name: "解析结果", note: "论文的逐页文字。重建要重新解析，不在这里删。" },
  { id: "figures", name: "论文配图", note: "打开过的论文里取出的图，用来在列表里认出是哪篇。随论文长期保存，论文从库里删掉才会跟着清掉。" },
  { id: "index", name: "搜索索引", note: "损坏或升级时会自己重建。" },
  { id: "db", name: "数据库", note: "论文库本身，不会自动删。" },
  { id: "backups", name: "数据库备份", note: "迁移前手工做的备份，要逐个确认才能删，不在这里删。" },
];

function StorageSection() {
  const [items, setItems] = useState<StorageItem[] | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const load = () => void api.storageUsage().then(setItems, (e) => setMsg({ ok: false, text: errText(e) }));
  useEffect(load, []);
  const clear = () => {
    setBusy(true);
    setConfirm(false);
    setMsg(null);
    api.clearWebCache().then(
      () => {
        setMsg({ ok: true, text: "已清空" });
        load();
      },
      (e) => setMsg({ ok: false, text: errText(e) }),
    ).finally(() => setBusy(false));
  };
  return (
    <>
      <h2>存储</h2>
      <p className="muted small">Paperca 的数据目录里各部分占多大。</p>
      {items === null ? (
        <p className={msg ? "error small" : "faint"}>{msg ? msg.text : "载入中…"}</p>
      ) : (
        <ul className="set-list">
          {STORAGE_ROWS.map((r) => {
            const size = items.find((i) => i.id === r.id)?.bytes ?? 0;
            return (
              <li key={r.id} className="set-row">
                <div className="set-row-head">
                  <span className="set-name">{r.name}</span>
                  <span className="small">{bytes(size)}</span>
                </div>
                <p className="faint small">{r.note}</p>
                {r.id === "web-cache" && (
                  <div className="row">
                    {confirm ? (
                      <>
                        <span className="small">清空网页缓存？</span>
                        <button className="primary" disabled={busy} onClick={clear}>确定清空</button>
                        <button className="link small" onClick={() => setConfirm(false)}>取消</button>
                      </>
                    ) : (
                      <button disabled={busy || size === 0} onClick={() => { setMsg(null); setConfirm(true); }}>清空</button>
                    )}
                    {msg && <span className={msg.ok ? "ok small" : "error small"}>{msg.text}</span>}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </>
  );
}

const REMOTE_PHASE: Record<RemoteStatus["phase"], string> = {
  off: "已关闭",
  connecting: "正在连接中继…",
  ready: "已连上中继，等浏览器打开链接",
  paired: "已连上中继，有浏览器在用",
};

/** Use this Mac's library from a browser elsewhere, through a relay server (docs/remote.md). */
function RemoteSection() {
  const [st, setSt] = useState<RemoteStatus | null>(null);
  const [origin, setOrigin] = useState("");
  const [shown, setShown] = useState(false);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  useEffect(() => {
    void Promise.all([api.remoteStatus(), api.remoteDefaultRelay()]).then(([s, d]) => {
      setSt(s);
      setOrigin(s.relay_origin ?? d);
    }, (e) => setMsg({ ok: false, text: errText(e) }));
    return listen<RemoteStatus>("remote-status", setSt);
  }, []);
  const run = (f: () => Promise<RemoteStatus>, done?: string) => {
    setBusy(true);
    setMsg(null);
    f().then((s) => {
      setSt(s);
      if (done) setMsg({ ok: true, text: done });
    }, (e) => setMsg({ ok: false, text: errText(e) })).finally(() => setBusy(false));
  };
  const copy = () => {
    if (!st?.pair_url) return;
    navigator.clipboard.writeText(st.pair_url).then(() => setMsg({ ok: true, text: "链接已复制" }), (e) => setMsg({ ok: false, text: errText(e) }));
  };
  if (!st) return <><h2>远程访问</h2>{msg ? <p className="error small">{msg.text}</p> : <p className="faint">载入中…</p>}</>;
  return (
    <>
      <h2>远程访问</h2>
      <p className="muted small">
        在别的电脑或手机的浏览器里用这台 Mac 上的论文库：搜索、阅读、问助手。Paperca 主动连到中继服务器，这台 Mac 不开任何端口；
        持有链接的人就能用，所以链接只发给自己。Paperca 退出或这台 Mac 睡眠时远程用不了。
      </p>
      <section className="set-role">
        <span className="set-name">中继服务器</span>
        <div className="row">
          <input value={origin} placeholder="https://paper.example.org" spellCheck={false} disabled={st.enabled} onChange={(e) => setOrigin(e.target.value)} />
          {st.enabled
            ? <button disabled={busy} onClick={() => run(api.remoteDisable)}>关闭</button>
            : <button className="primary" disabled={busy || !origin.trim()} onClick={() => run(() => api.remoteEnable(origin.trim()))}>开启</button>}
        </div>
        <p className="small">
          <span className={st.phase === "ready" || st.phase === "paired" ? "ok" : st.phase === "connecting" ? "warn" : "faint"}>{REMOTE_PHASE[st.phase]}</span>
          {st.error && <span className="error">　{st.error}</span>}
        </p>
      </section>
      {st.enabled && st.pair_url && (
        <section className="set-role">
          <span className="set-name">链接</span>
          <p className="faint small">在浏览器里打开它就配对好了。配对能保持大约一天，过期了再打开一次这个链接。</p>
          {shown && <p className="small"><code>{st.pair_url}</code></p>}
          <div className="row">
            <button onClick={copy}>复制链接</button>
            <button className="link small" onClick={() => setShown(!shown)}>{shown ? "隐藏" : "显示"}</button>
            <button className="link small" disabled={busy} onClick={() => run(api.remoteReset, "已换成新链接，旧链接和用它配对过的浏览器都不能再用")}>换一个新链接</button>
          </div>
        </section>
      )}
      {msg && <p className={msg.ok ? "ok small" : "error small"}>{msg.text}</p>}
    </>
  );
}

export function Settings(props: { state: OnboardingState; providers: Provider[]; onChanged: () => void; onClose: () => void }) {
  const [section, setSection] = useState<Section>("models");
  const agent = props.state.roles.agent;

  // The built-in browser's pages are native views above the window's content: hide them
  // while the settings are open (the same signal pane resizing uses).
  useEffect(() => {
    window.dispatchEvent(new CustomEvent(RESIZING, { detail: true }));
    const esc = (e: KeyboardEvent) => e.key === "Escape" && props.onClose();
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("keydown", esc);
      window.dispatchEvent(new CustomEvent(RESIZING, { detail: false }));
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div className="settings-back" onMouseDown={(e) => e.target === e.currentTarget && props.onClose()}>
      <div className="settings" role="dialog" aria-label="设置">
        <nav className="settings-nav">
          <span className="settings-title">设置</span>
          {SECTIONS.map((s) => (
            <button key={s.id} className={section === s.id ? "on" : ""} aria-current={section === s.id ? "page" : undefined} onClick={() => setSection(s.id)}>
              {s.label}
            </button>
          ))}
        </nav>
        <div className="settings-body">
          <button className="icon settings-close" title="关闭" aria-label="关闭设置" onClick={props.onClose}>
            <svg viewBox="0 0 16 16" aria-hidden><path d="M4.5 4.5l7 7M11.5 4.5l-7 7" /></svg>
          </button>
          {section === "models" && <ModelsSection state={props.state} providers={props.providers} onChanged={props.onChanged} />}
          {section === "search" && <SearchSection />}
          {section === "agents" && <AgentsSection model={agent ? agent.model : "没选模型"} />}
          {section === "library" && <LibrarySection state={props.state} onChanged={props.onChanged} />}
          {section === "storage" && <StorageSection />}
          {section === "remote" && <RemoteSection />}
        </div>
      </div>
    </div>
  );
}

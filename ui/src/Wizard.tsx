import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  api,
  errText,
  type InboxMode,
  type OnboardingState,
  type Provider,
  type TestResult,
} from "./api";
import { KeyField, ModelPicker, loadModels } from "./components";
import { joinPath, THIS_COMPUTER } from "./format";

type StepId = "provider" | "key" | "connect" | "model" | "bulk" | "library" | "scan" | "inbox" | "done";

const TITLES: Record<StepId, string> = {
  provider: "选择供应商",
  key: "填写 API key",
  connect: "测试连接",
  model: "选择模型",
  bulk: "后台批量任务",
  library: "论文库目录",
  scan: "扫描范围",
  inbox: "下载文件夹整理",
  done: "确认并完成",
};

const INBOX_OPTIONS: { value: InboxMode; label: string; hint: string }[] = [
  { value: "confirm", label: "确认", hint: "发现新论文后先放进收件箱，由你确认再移动。建议先用一周。" },
  { value: "auto", label: "自动", hint: "判断为论文后直接移动到论文库，可随时撤销。" },
  { value: "off", label: "关", hint: "不处理下载文件夹。" },
];

function Field(props: { title: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <section className="stack">
      <h1>{props.title}</h1>
      {props.hint && <p className="hint">{props.hint}</p>}
      {props.children}
    </section>
  );
}

export function Wizard(props: {
  state: OnboardingState;
  providers: Provider[];
  onCancel?: () => void;
  onDone: () => Promise<void>;
}) {
  const { state, providers, onCancel, onDone } = props;
  const agent = state.roles.agent;
  const bulk = state.roles.bulk;

  const [providerId, setProviderId] = useState(
    agent?.provider_id ?? providers.find((p) => state.providers_with_saved_key.includes(p.id))?.id ?? providers[0]?.id ?? "",
  );
  const [saved, setSaved] = useState(new Set(state.providers_with_saved_key));
  const [model, setModel] = useState(agent?.model ?? "");
  const [bulkSame, setBulkSame] = useState(!bulk || (bulk.provider_id === agent?.provider_id && bulk.model === agent?.model));
  const [bulkProviderId, setBulkProviderId] = useState(bulk?.provider_id ?? providerId);
  const [bulkModel, setBulkModel] = useState(bulk?.model ?? "");
  const [libraryRoot, setLibraryRoot] = useState(state.library_root ?? joinPath(state.home_dir, "Papers"));
  const [scanRoots, setScanRoots] = useState(state.scan_roots.length ? state.scan_roots : [state.home_dir]);
  const [inboxMode, setInboxMode] = useState<InboxMode>(state.inbox_mode);
  const [interval, setIntervalMinutes] = useState(state.inbox_check_interval_minutes);

  const [connect, setConnect] = useState<{ status: "idle" | "busy" | "ok" | "fail"; text?: string }>({ status: "idle" });
  const [test, setTest] = useState<{ busy: boolean; result?: TestResult; error?: string }>({ busy: false });
  const [finishing, setFinishing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const provider = providers.find((p) => p.id === providerId);
  const bulkProvider = providers.find((p) => p.id === bulkProviderId);
  const hasKey = (p?: Provider) => !!p && (!p.requires_key || saved.has(p.id));

  const steps = useMemo<StepId[]>(
    () => (provider && !provider.requires_key
      ? ["provider", "connect", "model", "bulk", "library", "scan", "inbox", "done"]
      : ["provider", "key", "connect", "model", "bulk", "library", "scan", "inbox", "done"]),
    [provider],
  );
  const [stepId, setStepId] = useState<StepId>("provider");
  const index = steps.indexOf(stepId);

  // Changing the provider invalidates everything derived from it.
  const chooseProvider = (id: string) => {
    if (id === providerId) return;
    setProviderId(id);
    setModel("");
    setConnect({ status: "idle" });
    setTest({ busy: false });
  };

  const runConnect = async () => {
    setConnect({ status: "busy" });
    const t0 = performance.now();
    try {
      const models = await loadModels(providerId, true);
      setConnect({ status: "ok", text: `连接成功，供应商提供 ${models.length} 个模型（${Math.round(performance.now() - t0)} ms）` });
    } catch (e) {
      setConnect({ status: "fail", text: errText(e) });
    }
  };

  useEffect(() => {
    if (stepId === "connect" && connect.status === "idle" && hasKey(provider)) void runConnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stepId]);

  const runModelTest = async () => {
    setTest({ busy: true });
    try {
      setTest({ busy: false, result: await api.testConnection(providerId, model) });
    } catch (e) {
      setTest({ busy: false, error: errText(e) });
    }
  };

  const addScanRoot = async () => {
    const dir = await api.pickFolder(state.home_dir);
    if (dir && !scanRoots.includes(dir)) setScanRoots([...scanRoots, dir]);
  };

  const canNext: Record<StepId, boolean> = {
    provider: !!provider,
    key: hasKey(provider),
    connect: connect.status !== "busy",
    model: !!model.trim(),
    bulk: bulkSame || (!!bulkModel.trim() && hasKey(bulkProvider)),
    library: !!libraryRoot.trim(),
    scan: scanRoots.length > 0,
    inbox: interval >= 5 || inboxMode === "off",
    done: true,
  };

  const finish = async () => {
    setFinishing(true);
    setError(null);
    try {
      await api.setModelRole("agent", providerId, model.trim());
      if (bulkSame) await api.setModelRole("bulk", providerId, model.trim());
      else await api.setModelRole("bulk", bulkProviderId, bulkModel.trim());
      await api.setLibrarySettings(libraryRoot, scanRoots, inboxMode, interval);
      await api.completeOnboarding();
      await onDone();
    } catch (e) {
      setError(errText(e));
      setFinishing(false);
    }
  };

  const keyHint = (p: Provider) => (p.requires_key ? "需要 key" : "无需 key");

  return (
    <div className="wizard">
      <aside className="wizard-rail">
        <div className="brand"><span>Paperca</span></div>
        <p className="lede">{onCancel ? "修改设置" : "第一次使用，花一分钟设置好。"}</p>
        <ol className="steps" aria-label="设置步骤">
          {steps.map((s, i) => (
            <li key={s} className={i === index ? "on" : i < index ? "past" : ""} aria-current={i === index ? "step" : undefined}>
              {TITLES[s]}
            </li>
          ))}
        </ol>
      </aside>

      <div className="wizard-sheet">
      <main className="wizard-body">
        {stepId === "provider" && (
          <Field title="你想用哪家的模型？" hint={`之后可以随时在设置里更换。key 只保存在${THIS_COMPUTER}上。`}>
            <div className="choices">
              {providers.map((p) => (
                <label key={p.id} className={`choice ${p.id === providerId ? "selected" : ""}`}>
                  <input type="radio" name="provider" checked={p.id === providerId} onChange={() => chooseProvider(p.id)} />
                  <span className="choice-title">{p.name}</span>
                  <span className="muted small">
                    {keyHint(p)}
                    {p.requires_key && saved.has(p.id) ? "，已保存" : ""}
                  </span>
                </label>
              ))}
            </div>
          </Field>
        )}

        {stepId === "key" && provider && (
          <Field title={`填写 ${provider.name} 的 API key`} hint="保存在本机应用数据目录里，只有你的账户能读；界面和日志都不会再显示它。">
            <KeyField provider={provider} hasKey={hasKey(provider)} onSaved={() => setSaved(new Set(saved).add(provider.id))} />
          </Field>
        )}

        {stepId === "connect" && provider && (
          <Field title="测试连接" hint={`向 ${provider.name} 请求模型列表，确认 key 可用。`}>
            {connect.status === "busy" && <p className="muted">连接中…</p>}
            {connect.status === "ok" && <p className="notice">{connect.text}</p>}
            {connect.status === "fail" && (
              <>
                <p className="notice bad">{connect.text}</p>
                <p className="muted small">也可以继续，下一步手填模型 ID。</p>
              </>
            )}
            <div className="row">
              <button onClick={() => void runConnect()} disabled={connect.status === "busy"}>重新测试</button>
            </div>
          </Field>
        )}

        {stepId === "model" && provider && (
          <Field title="选择主模型（agent）" hint="用于对话、问答和需要推理的任务。">
            <ModelPicker providerId={providerId} value={model} onChange={(m) => { setModel(m); setTest({ busy: false }); }} />
            <div className="row">
              <button disabled={!model.trim() || test.busy} onClick={() => void runModelTest()}>
                {test.busy ? "测试中…" : "发送测试请求"}
              </button>
              {test.result?.ok && <span className="ok">可用，耗时 {test.result.latency_ms} ms</span>}
              {test.result && !test.result.ok && <span className="error">失败：{test.result.error}</span>}
              {test.error && <span className="error">{test.error}</span>}
            </div>
          </Field>
        )}

        {stepId === "bulk" && (
          <Field title="后台批量任务用哪个模型？" hint="批量解析、抽取元数据这类任务量大，可以选便宜或额度充足的模型。">
            <label className="check">
              <input type="radio" name="bulk" checked={bulkSame} onChange={() => setBulkSame(true)} />
              和主模型一样（{provider?.name}，{model}）
            </label>
            <label className="check">
              <input type="radio" name="bulk" checked={!bulkSame} onChange={() => setBulkSame(false)} />
              另外选择
            </label>
            {!bulkSame && bulkProvider && (
              <div className="stack indent">
                <select value={bulkProviderId} onChange={(e) => { setBulkProviderId(e.target.value); setBulkModel(""); }}>
                  {providers.map((p) => (
                    <option key={p.id} value={p.id}>{p.name}</option>
                  ))}
                </select>
                {!hasKey(bulkProvider) && (
                  <KeyField provider={bulkProvider} hasKey={false} onSaved={() => setSaved(new Set(saved).add(bulkProvider.id))} />
                )}
                {hasKey(bulkProvider) && <ModelPicker providerId={bulkProviderId} value={bulkModel} onChange={setBulkModel} />}
              </div>
            )}
          </Field>
        )}

        {stepId === "library" && (
          <Field title="论文库放在哪里？" hint="整理过的论文会按年份和作者命名放在这个目录。默认 ~/Papers。">
            <div className="row">
              <input value={libraryRoot} spellCheck={false} onChange={(e) => setLibraryRoot(e.target.value)} />
              <button onClick={async () => { const d = await api.pickFolder(libraryRoot); if (d) setLibraryRoot(d); }}>选择…</button>
            </div>
          </Field>
        )}

        {stepId === "scan" && (
          <Field title="去哪里找论文？" hint="这些目录会被扫描（原地索引，不会搬动）。临时目录、构建产物和日志目录会自动忽略。">
            <ul className="paths">
              {scanRoots.map((r) => (
                <li key={r}>
                  <code>{r}</code>
                  <button className="link" onClick={() => setScanRoots(scanRoots.filter((x) => x !== r))}>移除</button>
                </li>
              ))}
            </ul>
            <div className="row">
              <button onClick={() => void addScanRoot()}>添加目录…</button>
            </div>
          </Field>
        )}

        {stepId === "inbox" && (
          <Field title="下载文件夹里新出现的论文怎么处理？">
            <div className="choices">
              {INBOX_OPTIONS.map((o) => (
                <label key={o.value} className={`choice ${o.value === inboxMode ? "selected" : ""}`}>
                  <input type="radio" name="inbox" checked={o.value === inboxMode} onChange={() => setInboxMode(o.value)} />
                  <span className="choice-title">{o.label}</span>
                  <span className="muted small">{o.hint}</span>
                </label>
              ))}
            </div>
            {inboxMode !== "off" && (
              <label className="row">
                <span>每</span>
                <input
                  className="num"
                  type="number"
                  min={5}
                  max={1440}
                  value={interval}
                  onChange={(e) => setIntervalMinutes(Number(e.target.value))}
                />
                <span>分钟检查一次（另有实时监听）</span>
              </label>
            )}
          </Field>
        )}

        {stepId === "done" && (
          <Field title="准备好了" hint="这些都可以之后在设置里修改。">
            <dl className="summary">
              <dt>主模型</dt><dd>{provider?.name}，{model}</dd>
              <dt>批量任务</dt><dd>{bulkSame ? "同主模型" : `${bulkProvider?.name}，${bulkModel}`}</dd>
              <dt>论文库</dt><dd><code>{libraryRoot}</code></dd>
              <dt>扫描范围</dt><dd>{scanRoots.map((r) => <code key={r}>{r}</code>)}</dd>
              <dt>下载整理</dt>
              <dd>{INBOX_OPTIONS.find((o) => o.value === inboxMode)?.label}{inboxMode !== "off" ? `，每 ${interval} 分钟` : ""}</dd>
            </dl>
            {error && <p className="error">{error}</p>}
          </Field>
        )}
      </main>

      <footer className="wizard-foot">
        <div>{onCancel ? <button className="link" onClick={onCancel}>取消</button> : <span className="faint small">第 {index + 1} 步，共 {steps.length} 步</span>}</div>
        <div className="row">
          <button disabled={index === 0} onClick={() => setStepId(steps[index - 1])}>上一步</button>
          {stepId !== "done" ? (
            <button className="primary" disabled={!canNext[stepId]} onClick={() => setStepId(steps[index + 1])}>下一步</button>
          ) : (
            <button className="primary" disabled={finishing} onClick={() => void finish()}>
              {finishing ? "保存中…" : "完成"}
            </button>
          )}
        </div>
      </footer>
      </div>
    </div>
  );
}

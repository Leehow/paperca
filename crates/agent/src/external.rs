//! External agents as assistant backends: Codex (`codex exec`) and Grok Build (`grok -p`), run
//! headless in a workspace of our own, read-only, with the library's tools as an MCP server
//! ([`crate::mcp`]) and a skill that says how to use them. Their JSON event streams are turned
//! into our [`AgentEvent`]s, so the UI is the same whichever agent answers.
//!
//! Read-only: Codex runs with `sandbox_mode = "read-only"`; Grok with a sandbox profile that
//! extends `read-only` and denies the key file. The MCP server is started by the agent itself,
//! outside its shell sandbox, so the library and its keys stay usable without the agent ever
//! seeing a key. Nothing is written to the user's own Codex / Grok configuration.

use crate::images;
use crate::turn::Emit;
use crate::wire::AgentEvent;
use paperca_llm::{ImageRef, ToolCall};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Codex,
    Grok,
}

impl Backend {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "codex" => Some(Backend::Codex),
            "grok" => Some(Backend::Grok),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Codex => "codex",
            Backend::Grok => "grok",
        }
    }
    pub fn program(self) -> &'static str {
        match self {
            Backend::Codex => "codex",
            Backend::Grok => "grok",
        }
    }
}

/// The model and reasoning effort the user chose for an agent; `None`: the agent's own default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// How the workspace and the agents are set up.
#[derive(Debug, Clone)]
pub struct ExternalConfig {
    /// Our own folder the agents run in (instructions, skills, sandbox and MCP config).
    pub workspace: PathBuf,
    /// The app data directory (the database: the MCP server writes there; the key file is
    /// denied to the agent's own commands).
    pub data_dir: PathBuf,
    /// The MCP server command: program and arguments (`paperca-app mcp`).
    pub mcp_program: PathBuf,
    pub mcp_args: Vec<String>,
}

/// Grok's built-in tools that look around or change the disk (its edit tools need read_file).
const GROK_DISALLOWED: &str = "run_terminal_command,read_file,grep,list_dir,glob,search_replace,write_file";

pub const SKILL: &str = r#"---
name: paperca-library
description: 用户本地的论文库 Paperca。凡是找论文、按描述找某篇、读论文原文、比较几篇论文、问库里有什么，都用它的 MCP 工具（paperca 服务器：search_library、semantic_search、list_papers、get_paper、read_pages、view_pages、find_in_paper、open_paper、read_web_page、search_online）。问到论文里的图、曲线、照片、表格时用 view_pages 看页面图片。
---

# Paperca 论文库

用户的论文都在 Paperca 里，通过 MCP 服务器 `paperca` 的工具访问，不要去文件系统里找 PDF。

- 找论文：关键词用 `search_library`；描述性的说法（「李雪明那篇二次电子的」「有断层重构示意图的综述」）用 `semantic_search`，它会给出最相关的页码。可以换几种说法多查几次。
- 看一篇：`get_paper` 看元数据和摘要；`read_pages` 读原文（每次最多 6 页，PDF 页码从 1 开始）；`find_in_paper` 在一篇里找关键词所在的页。
- 论文里的图、曲线、显微照片、示意图、表格，`read_pages` 的文字里看不到。用户问到这些，或页面文字写着「Fig. 3 显示……」而你需要看到图本身时，先用 `find_in_paper` / `read_pages` 定位页码，再用 `view_pages`（`paper_id` 和 `pages`，一次最多 4 页）取回那几页的图片，看图后作答，并说明是哪一页的哪张图。
- 回答要依据读到的原文。引用论文写 `[[paper:ID]]`，引用某页写 `[[paper:ID#pN]]`，界面会把它们变成可点的标签。
- 找库里没有的文献、要下载地址时，用 `search_online` 上网检索（Semantic Scholar、OpenAlex、PubMed、IEEE Xplore、ScienceDirect），回答里列出下载链接，开放获取的 PDF 放前面。
- 用户在 Paperca 的内置浏览器里看网页或在线 PDF 时（界面上下文里有 web_page），用 `read_web_page` 读它的内容。
- 用户想看某篇，或回答里提到的某页值得直接看时，用 `open_paper` 在 Paperca 里打开到那一页。
- 论文库是只读的：不要尝试修改、移动或删除文件。
- 用中文回答，除非用户用别的语言提问。
"#;

const AGENTS_MD: &str = r#"# Paperca 助手

你在 Paperca（用户的个人论文库应用）里当助手。用户的问题大多关于他自己收藏的论文。

- 只通过 `paperca-library` skill 里说的 MCP 工具（服务器 `paperca`）检索和阅读论文，再回答；不要凭记忆编造论文内容。
- 不要用命令行、文件读取或 grep 去翻文件系统、数据库或任何源代码：论文的全文、页码、元数据都能从 MCP 工具拿到。需要库外的信息时可以上网搜索。
- 每条消息末尾的「【界面上下文】」是用户此刻在看什么（打开的论文、页码、选中的论文、搜索框里的字），据此理解「这篇」「这一页」。
- 这个工作目录和用户的文件都是只读的，不要修改任何文件。
- 用中文回答，可以用 Markdown 和 LaTeX 公式（$...$、$$...$$），引用写成 [[paper:ID]] 或 [[paper:ID#pN]]。
"#;

impl ExternalConfig {
    /// Write (or refresh) the workspace: instructions, the skill for both agents, Grok's sandbox
    /// profile and the MCP server for Grok. Idempotent.
    pub fn prepare(&self) -> std::io::Result<()> {
        let w = &self.workspace;
        std::fs::create_dir_all(w)?;
        std::fs::write(w.join("AGENTS.md"), AGENTS_MD)?;
        for dir in [".agents/skills/paperca-library", ".grok/skills/paperca-library"] {
            std::fs::create_dir_all(w.join(dir))?;
            std::fs::write(w.join(dir).join("SKILL.md"), SKILL)?;
        }
        let data = self.data_dir.to_string_lossy();
        let sandbox = format!(
            "# Written by Paperca: the assistant may read but not write, and never read the key file.\n\
             [profiles.paperca]\nextends = \"read-only\"\nrestrict_network = false\ndeny = [{}]\n",
            toml_str(&format!("{data}/.env"))
        );
        std::fs::write(w.join(".grok/sandbox.toml"), sandbox)?;
        let mcp = json!({ "mcpServers": { "paperca": { "command": self.mcp_program, "args": self.mcp_args } } });
        std::fs::write(w.join(".mcp.json"), serde_json::to_string_pretty(&mcp).unwrap_or_default())?;
        Ok(())
    }

    /// Codex app server: the thread settings (read-only, no approvals, our MCP server), and
    /// the model when the user chose one (else Codex's own default).
    fn codex_thread_params(&self, resume: Option<&str>, choice: &Choice) -> Value {
        let mut p = json!({
            "cwd": self.workspace,
            "sandbox": "read-only",
            "approvalPolicy": "never",
            "config": {
                "mcp_servers.paperca.command": self.mcp_program,
                "mcp_servers.paperca.args": self.mcp_args,
                // Our tools only read the library (and open a paper in the app): no prompts.
                "mcp_servers.paperca.default_tools_approval_mode": "approve",
            },
        });
        if let Some(t) = resume {
            p["threadId"] = json!(t);
        }
        if let Some(m) = &choice.model {
            p["model"] = json!(m);
        }
        if let Some(e) = &choice.effort {
            p["config"]["model_reasoning_effort"] = json!(e);
        }
        p
    }

    /// The command line for one turn (Grok: the whole turn; Codex: its app server, which gets
    /// the model with the thread).
    /// `prompt_json` (Grok only): the prompt as ACP content blocks, when pictures go with it.
    pub fn command(&self, backend: Backend, resume: Option<&str>, choice: &Choice, prompt: &str, prompt_json: Option<&str>) -> (String, Vec<String>) {
        let mut a: Vec<String> = Vec::new();
        match backend {
            // Codex runs as its app server (JSON-RPC on stdio, see `codex_requests`): unlike
            // `codex exec --json` it streams the answer as it is written.
            Backend::Codex => a.push("app-server".into()),
            Backend::Grok => {
                match prompt_json {
                    Some(j) => a.extend(["--prompt-json".into(), j.into()]),
                    None => a.extend(["-p".into(), prompt.into()]),
                }
                a.extend(["--output-format".into(), "streaming-json".into()]);
                a.extend(["--cwd".into(), self.workspace.to_string_lossy().into_owned()]);
                a.extend(["--sandbox".into(), "paperca".into(), "--permission-mode".into(), "dontAsk".into()]);
                // Our own workspace: let Grok start the MCP server from its `.mcp.json`.
                a.push("--trust".into());
                // The library is reached through the MCP tools, not by looking around the disk.
                a.extend(["--disallowed-tools".into(), GROK_DISALLOWED.into()]);
                if let Some(t) = resume {
                    a.extend(["--resume".into(), t.into()]);
                }
                if let Some(m) = &choice.model {
                    a.extend(["--model".into(), m.clone()]);
                }
                if let Some(e) = &choice.effort {
                    a.extend(["--reasoning-effort".into(), e.clone()]);
                }
            }
        }
        (backend.program().to_string(), a)
    }
}

fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Tool names as our UI knows them (MCP tools arrive prefixed with the server).
fn tool_name(raw: &str) -> String {
    let r = raw.rsplit("__").next().unwrap_or(raw);
    r.strip_prefix("paperca.").or_else(|| r.strip_prefix("paperca/")).unwrap_or(r).to_string()
}

fn first_line(s: &str, n: usize) -> String {
    let l = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    l.chars().take(n).collect()
}

/// What one turn produced, for the stored history.
#[derive(Debug, Clone, Default)]
pub struct TurnRecord {
    /// The agent's conversation id (to resume with).
    pub thread: Option<String>,
    pub text: String,
    pub tools: Vec<ToolCall>,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub steps: u32,
    pub error: Option<String>,
}

/// What the runner does after a message.
#[derive(Debug, PartialEq)]
pub enum Next {
    Nothing,
    /// Codex: the thread is ready, send the user's message.
    StartTurn(String),
    /// Codex: answer this server request (with a refusal).
    Reply(Value),
    /// The turn is over.
    Done,
}

/// Translates one backend's JSON lines into our events.
pub struct Translator {
    backend: Backend,
    pub rec: TurnRecord,
    step: u32,
    /// Grok streams text in pieces: a new step starts after a tool call.
    after_tool: bool,
}

impl Translator {
    pub fn new(backend: Backend) -> Self {
        Translator { backend, rec: TurnRecord::default(), step: 0, after_tool: true }
    }

    fn step_if_needed(&mut self, emit: &Emit) {
        if self.after_tool {
            self.step += 1;
            self.after_tool = false;
            emit(AgentEvent::Step { n: self.step });
        }
    }

    pub fn line(&mut self, v: &Value, emit: &Emit) -> Next {
        match self.backend {
            Backend::Codex => self.codex(v, emit),
            Backend::Grok => {
                self.grok(v, emit);
                Next::Nothing
            }
        }
    }

    fn tool_start(&mut self, id: &str, name: &str, args: Value, emit: &Emit) {
        if self.step == 0 {
            self.step_if_needed(emit);
        }
        self.after_tool = true;
        self.rec.tools.push(ToolCall { id: id.into(), name: name.into(), args: args.clone() });
        emit(AgentEvent::ToolStart { id: id.into(), name: name.into(), args });
    }

    /// One message from the Codex app server: a reply to our requests (id 2: the thread) or a
    /// notification.
    fn codex(&mut self, v: &Value, emit: &Emit) -> Next {
        if v.get("method").is_none() {
            if let Some(e) = v.get("error") {
                self.rec.error = Some(e["message"].as_str().unwrap_or("Codex 出错了").to_string());
                return Next::Done;
            }
            if v["id"] == 2 {
                let id = v["result"]["thread"]["id"].as_str().map(str::to_string);
                self.rec.thread = id.clone();
                return id.map_or(Next::Done, Next::StartTurn);
            }
            return Next::Nothing;
        }
        let p = &v["params"];
        match v["method"].as_str().unwrap_or("") {
            "item/agentMessage/delta" => {
                self.step_if_needed(emit);
                let t = p["delta"].as_str().unwrap_or("");
                self.rec.text.push_str(t);
                emit(AgentEvent::Text { text: t.to_string() });
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                self.step_if_needed(emit);
                emit(AgentEvent::Reasoning { text: p["delta"].as_str().unwrap_or("").to_string() });
            }
            "item/started" | "item/completed" => {
                let done = v["method"] == "item/completed";
                let it = &p["item"];
                let id = it["id"].as_str().unwrap_or("").to_string();
                match it["type"].as_str().unwrap_or("") {
                    // Separate one message from the next (the text itself comes as deltas).
                    "agentMessage" if !done && !self.rec.text.is_empty() => {
                        self.rec.text.push_str("\n\n");
                        emit(AgentEvent::Text { text: "\n\n".into() });
                    }
                    "commandExecution" if !done => self.tool_start(&id, "shell", json!({ "command": it["command"] }), emit),
                    "commandExecution" => {
                        let ok = it["exitCode"].as_i64() == Some(0);
                        emit(AgentEvent::ToolEnd { id, ok, summary: first_line(it["aggregatedOutput"].as_str().unwrap_or(""), 60) });
                    }
                    "mcpToolCall" if !done => {
                        let name = tool_name(it["tool"].as_str().unwrap_or("tool"));
                        self.tool_start(&id, &name, it["arguments"].clone(), emit);
                    }
                    "mcpToolCall" => {
                        let ok = it["status"].as_str() == Some("completed") && it["error"].is_null();
                        let text = it["result"]["content"][0]["text"].as_str().or_else(|| it["error"]["message"].as_str()).unwrap_or("");
                        emit(AgentEvent::ToolEnd { id, ok, summary: first_line(text, 60) });
                    }
                    "webSearch" if !done => self.tool_start(&id, "web_search", json!({ "query": it["query"] }), emit),
                    "webSearch" => emit(AgentEvent::ToolEnd { id, ok: true, summary: "网页搜索".into() }),
                    _ => {}
                }
            }
            "thread/tokenUsage/updated" => {
                let t = &p["tokenUsage"]["total"];
                self.rec.tokens_in = t["inputTokens"].as_u64().unwrap_or(0);
                self.rec.tokens_out = t["outputTokens"].as_u64().unwrap_or(0);
            }
            "error" => {
                if p["willRetry"] != true {
                    self.rec.error = Some(p["error"]["message"].as_str().unwrap_or("Codex 出错了").to_string());
                }
            }
            "turn/completed" => {
                if p["turn"]["status"] == "failed" {
                    let m = p["turn"]["error"]["message"].as_str().unwrap_or("Codex 没有答完");
                    self.rec.error.get_or_insert_with(|| m.to_string());
                }
                return Next::Done;
            }
            _ => {}
        }
        // A request from the server (an approval we never grant): answered so it does not wait.
        if let Some(id) = v.get("id") {
            return Next::Reply(id.clone());
        }
        Next::Nothing
    }

    fn grok(&mut self, v: &Value, emit: &Emit) {
        match v["type"].as_str().unwrap_or("") {
            "text" => {
                self.step_if_needed(emit);
                let t = v["data"].as_str().unwrap_or("");
                self.rec.text.push_str(t);
                emit(AgentEvent::Text { text: t.to_string() });
            }
            "thought" => {
                self.step_if_needed(emit);
                emit(AgentEvent::Reasoning { text: v["data"].as_str().unwrap_or("").to_string() });
            }
            "tool_call" => {
                let id = v["toolCallId"].as_str().unwrap_or("").to_string();
                let raw = v["toolName"].as_str().or_else(|| v["title"].as_str()).unwrap_or("tool");
                // MCP tools come wrapped: use_tool {tool_name: "paperca__x", tool_input}.
                let (name, args) = match (raw, v["rawInput"]["tool_name"].as_str()) {
                    ("use_tool", Some(inner)) => (tool_name(inner), v["rawInput"]["tool_input"].clone()),
                    ("run_terminal_command", _) => ("shell".to_string(), v["rawInput"].clone()),
                    _ => (tool_name(raw), v["rawInput"].clone()),
                };
                self.tool_start(&id, &name, args, emit);
            }
            "tool_call_update" => {
                let status = v["status"].as_str().unwrap_or("");
                if status == "completed" || status == "failed" {
                    let id = v["toolCallId"].as_str().unwrap_or("").to_string();
                    let text = v["content"][0]["content"]["text"].as_str().unwrap_or("");
                    emit(AgentEvent::ToolEnd { id, ok: status == "completed", summary: first_line(text, 60) });
                }
            }
            "end" => {
                self.rec.thread = v["sessionId"].as_str().map(str::to_string);
                self.rec.tokens_in = v["usage"]["input_tokens"].as_u64().unwrap_or(0);
                self.rec.tokens_out = v["usage"]["output_tokens"].as_u64().unwrap_or(0);
            }
            "error" => self.rec.error = Some(v["message"].as_str().or_else(|| v["data"].as_str()).unwrap_or("Grok 出错了").to_string()),
            _ => {}
        }
    }
}

/// Run one turn. Emits events as they come; stops (killing the agent) when `cancel` is set.
/// `choice`: the user's model and effort for this agent; unset parts are the agent's own.
pub async fn run_turn(
    cfg: &ExternalConfig,
    backend: Backend,
    resume: Option<&str>,
    choice: &Choice,
    prompt: &str,
    images: &[ImageRef],
    cancel: &AtomicBool,
    emit: &Emit,
) -> TurnRecord {
    let mut tr = Translator::new(backend);
    if let Err(e) = cfg.prepare() {
        tr.rec.error = Some(format!("准备工作目录失败：{e}"));
        return tr.rec;
    }
    // Codex gets the picture files' paths in `turn/start`; Grok gets the pictures in its command line.
    let prompt_json = match (backend, images.is_empty()) {
        (Backend::Grok, false) => match images::grok_prompt_json(prompt, images) {
            Ok(j) => Some(j),
            Err(e) => {
                tr.rec.error = Some(e);
                return tr.rec;
            }
        },
        _ => None,
    };
    let (program, args) = cfg.command(backend, resume, choice, prompt, prompt_json.as_deref());
    let mut cmd = tokio::process::Command::new(locate(backend).unwrap_or_else(|| PathBuf::from(&program)));
    cmd.args(&args).current_dir(&cfg.workspace).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    cmd.env("PATH", search_path());
    no_window(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            tr.rec.error = Some(format!("启动 {program} 失败：{e}（装好并登录 {program} 命令行了吗？）"));
            return tr.rec;
        }
    };
    let mut stderr = child.stderr.take();
    let mut stdin = child.stdin.take();
    let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
    if backend == Backend::Codex {
        let (method, params) = if resume.is_some() { ("thread/resume", cfg.codex_thread_params(resume, choice)) } else { ("thread/start", cfg.codex_thread_params(None, choice)) };
        for m in [
            json!({ "id": 1, "method": "initialize", "params": { "clientInfo": { "name": "paperca", "version": env!("CARGO_PKG_VERSION") } } }),
            json!({ "method": "initialized" }),
            json!({ "id": 2, "method": method, "params": params }),
        ] {
            write_line(&mut stdin, &m).await;
        }
    } else {
        stdin = None;
    }
    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill().await;
            break;
        }
        let next = tokio::time::timeout(std::time::Duration::from_millis(300), lines.next_line()).await;
        match next {
            Err(_) => continue,
            Ok(Ok(Some(l))) => {
                let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                match tr.line(&v, emit) {
                    Next::Nothing => {}
                    Next::StartTurn(thread) => {
                        let input = images::codex_input(prompt, images);
                        write_line(&mut stdin, &json!({ "id": 3, "method": "turn/start", "params": { "threadId": thread, "input": input } })).await;
                    }
                    Next::Reply(id) => {
                        write_line(&mut stdin, &json!({ "id": id, "error": { "code": -32601, "message": "not supported by Paperca" } })).await;
                    }
                    Next::Done => {
                        // The app server keeps running between turns; this turn is over.
                        let _ = child.kill().await;
                        break;
                    }
                }
            }
            Ok(_) => break,
        }
    }
    let status = child.wait().await.ok();
    let failed = status.is_some_and(|s| !s.success()) && backend != Backend::Codex || backend == Backend::Codex && tr.rec.thread.is_none();
    if !cancel.load(Ordering::SeqCst) && failed && tr.rec.error.is_none() && tr.rec.text.is_empty() {
        let mut err = String::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_string(&mut err).await;
        }
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        tr.rec.error = Some(if last.is_empty() { format!("{program} 退出了") } else { last });
    }
    tr.rec.steps = tr.step;
    tr.rec
}

// ── The user's own Codex / Grok: the same skill and MCP server, installed on request ──

/// Left in the skill folder we install, so we only ever remove our own.
const MARK: &str = ".installed-by-paperca";
const SKILL_DIR: &str = "paperca-library";

fn global_skill_dir(backend: Backend) -> Option<PathBuf> {
    let home = dirs_home()?;
    Some(match backend {
        Backend::Codex => home.join(".codex/skills").join(SKILL_DIR),
        Backend::Grok => home.join(".grok/skills").join(SKILL_DIR),
    })
}

/// Whether our skill is in the user's own Codex / Grok.
pub fn installed_globally(backend: Backend) -> bool {
    global_skill_dir(backend).is_some_and(|d| d.join(MARK).exists())
}

async fn cli(backend: Backend, args: &[String]) -> Result<(), String> {
    let mut cmd = tokio::process::Command::new(locate(backend).ok_or_else(|| format!("找不到 {}", backend.program()))?);
    cmd.args(args).env("PATH", search_path()).stdin(Stdio::null());
    no_window(&mut cmd);
    let out = cmd
        .output()
        .await
        .map_err(|e| format!("运行 {} 失败：{e}", backend.program()))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("失败了").trim().to_string())
    }
}

/// Put the skill into the user's own Codex / Grok and register the MCP server there (their
/// own `mcp add`), so the library is at hand in their everyday sessions too.
pub async fn install_globally(cfg: &ExternalConfig, backend: Backend) -> Result<(), String> {
    let dir = global_skill_dir(backend).ok_or("找不到主目录")?;
    if dir.exists() && !dir.join(MARK).exists() {
        return Err(format!("{} 里已经有一个同名的 skill（{SKILL_DIR}），不是 Paperca 装的，没有覆盖", dir.display()));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("SKILL.md"), SKILL).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(MARK), "").map_err(|e| e.to_string())?;
    match backend {
        // `codex mcp add` rewrites the whole config file; add our table at its end instead.
        Backend::Codex => {
            let path = codex_config()?;
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mut kept = without_codex_block(&text);
            if !kept.is_empty() && !kept.ends_with('\n') {
                kept.push('\n');
            }
            kept.push_str(&codex_block(cfg));
            std::fs::write(&path, kept).map_err(|e| e.to_string())
        }
        Backend::Grok => {
            let mut args: Vec<String> = vec!["mcp".into(), "add".into(), "paperca".into()];
            args.push(cfg.mcp_program.to_string_lossy().into_owned());
            args.push("--".into());
            args.extend(cfg.mcp_args.iter().cloned());
            cli(backend, &args).await
        }
    }
}

const CODEX_BEGIN: &str = "# >>> paperca (added by the Paperca app; it removes this block)";
const CODEX_END: &str = "# <<< paperca";

fn codex_config() -> Result<PathBuf, String> {
    let home = dirs_home().ok_or("找不到主目录")?;
    let dir = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".codex"));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("config.toml"))
}

/// Our MCP server for the user's Codex. Its tools only read the library (and open a paper
/// in the app), so they run without an approval prompt each time.
fn codex_block(cfg: &ExternalConfig) -> String {
    let args = cfg.mcp_args.iter().map(|a| toml_str(a)).collect::<Vec<_>>().join(", ");
    format!(
        "\n{CODEX_BEGIN}\n[mcp_servers.paperca]\ncommand = {}\nargs = [{args}]\ndefault_tools_approval_mode = \"approve\"\n{CODEX_END}\n",
        toml_str(&cfg.mcp_program.to_string_lossy())
    )
}

/// The config text without our block (and the blank line before it).
fn without_codex_block(text: &str) -> String {
    let (Some(a), Some(b)) = (text.find(CODEX_BEGIN), text.find(CODEX_END)) else { return text.to_string() };
    if b < a {
        return text.to_string();
    }
    let end = b + CODEX_END.len();
    let end = if text[end..].starts_with('\n') { end + 1 } else { end };
    let start = if text[..a].ends_with("\n\n") { a - 1 } else { a };
    format!("{}{}", &text[..start], &text[end..])
}

/// Undo [`install_globally`]: our skill folder and the `paperca` MCP server.
pub async fn uninstall_globally(backend: Backend) -> Result<(), String> {
    if let Some(dir) = global_skill_dir(backend).filter(|d| d.join(MARK).exists()) {
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    match backend {
        Backend::Codex => {
            let path = codex_config()?;
            let Ok(text) = std::fs::read_to_string(&path) else { return Ok(()) };
            let kept = without_codex_block(&text);
            if kept != text {
                std::fs::write(&path, kept).map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        Backend::Grok => cli(backend, &["mcp", "remove", "paperca"].map(String::from)).await,
    }
}

/// The user's home folder (`$HOME`; the profile folder on Windows).
fn dirs_home() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME");
    home.map(PathBuf::from)
}

/// Where the CLIs are usually installed, besides PATH: Homebrew and npm's global folders on
/// macOS, npm's global folder (`%APPDATA%\npm`) on Windows.
fn install_dirs() -> Vec<PathBuf> {
    let home = dirs_home().unwrap_or_default();
    #[cfg(windows)]
    {
        let mut v = vec![home.join(".local").join("bin")];
        if let Some(a) = std::env::var_os("APPDATA") {
            v.push(PathBuf::from(a).join("npm"));
        }
        v
    }
    #[cfg(not(windows))]
    {
        vec![home.join(".local/bin"), home.join(".npm-global/bin"), PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")]
    }
}

/// Apps started from Finder get a minimal PATH; the CLIs live in the user's usual places.
pub(crate) fn search_path() -> std::ffi::OsString {
    let mut paths: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for e in install_dirs() {
        if !paths.contains(&e) {
            paths.push(e);
        }
    }
    std::env::join_paths(paths).unwrap_or_default()
}

/// File names the program can have: itself, or on Windows with an executable extension
/// (npm installs `codex.cmd`).
fn program_files(program: &str) -> Vec<String> {
    if cfg!(windows) {
        ["exe", "cmd", "bat"].iter().map(|e| format!("{program}.{e}")).collect()
    } else {
        vec![program.to_string()]
    }
}

/// Windows: a console program started by a GUI app would open a console window.
pub(crate) fn no_window(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Where the backend's program is on the search path.
pub(crate) fn locate(backend: Backend) -> Option<PathBuf> {
    let names = program_files(backend.program());
    std::env::split_paths(&search_path()).flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>()).find(|p| p.is_file())
}

async fn write_line(stdin: &mut Option<tokio::process::ChildStdin>, v: &Value) {
    use tokio::io::AsyncWriteExt;
    if let Some(w) = stdin.as_mut() {
        let _ = w.write_all(format!("{v}\n").as_bytes()).await;
        let _ = w.flush().await;
    }
}

/// Whether the backend's command line tool can be found.
pub fn available(backend: Backend) -> bool {
    locate(backend).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn recorder() -> (Emit, Arc<Mutex<Vec<AgentEvent>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let l2 = log.clone();
        (Arc::new(move |e| l2.lock().unwrap().push(e)), log)
    }

    #[test]
    fn codex_app_server_messages() {
        let (emit, log) = recorder();
        let mut t = Translator::new(Backend::Codex);
        let mut nexts = Vec::new();
        for l in [
            r#"{"id":1,"result":{"userAgent":"x"}}"#,
            r#"{"id":2,"result":{"thread":{"id":"th-1"}}}"#,
            r#"{"method":"item/started","params":{"item":{"type":"mcpToolCall","id":"i1","server":"paperca","tool":"semantic_search","arguments":{"query":"二次电子"},"status":"inProgress"}}}"#,
            r#"{"method":"item/completed","params":{"item":{"type":"mcpToolCall","id":"i1","tool":"semantic_search","arguments":{},"status":"completed","result":{"content":[{"type":"text","text":"按意思最接近的 2 篇：\n…"}]},"error":null}}}"#,
            r#"{"method":"item/started","params":{"item":{"type":"agentMessage","id":"m1","text":""}}}"#,
            r#"{"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"找到 "}}"#,
            r#"{"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"[[paper:141#p2]]"}}"#,
            r#"{"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"total":{"inputTokens":10,"outputTokens":3}}}}"#,
            r#"{"id":7,"method":"item/commandExecution/requestApproval","params":{}}"#,
            r#"{"method":"turn/completed","params":{"turn":{"status":"completed","error":null}}}"#,
        ] {
            nexts.push(t.line(&serde_json::from_str(l).unwrap(), &emit));
        }
        assert_eq!(nexts[1], Next::StartTurn("th-1".into()));
        assert_eq!(nexts[8], Next::Reply(json!(7)));
        assert_eq!(nexts[9], Next::Done);
        assert_eq!(t.rec.thread.as_deref(), Some("th-1"));
        assert_eq!(t.rec.text, "找到 [[paper:141#p2]]");
        assert_eq!(t.rec.tools[0].name, "semantic_search");
        assert_eq!((t.rec.tokens_in, t.rec.tokens_out), (10, 3));
        let log = log.lock().unwrap();
        assert!(matches!(&log[0], AgentEvent::Step { n: 1 }));
        assert!(matches!(&log[1], AgentEvent::ToolStart { name, .. } if name == "semantic_search"));
        assert!(matches!(&log[2], AgentEvent::ToolEnd { ok: true, summary, .. } if summary.starts_with("按意思最接近")));
        assert!(matches!(&log[3], AgentEvent::Step { n: 2 }), "text after a tool is a new step");
    }

    #[test]
    fn grok_events() {
        let (emit, log) = recorder();
        let mut t = Translator::new(Backend::Grok);
        for l in [
            r#"{"type":"text","data":"我查一下"}"#,
            r#"{"type":"tool_call","toolCallId":"c1","title":"search_library","toolName":"mcp__paperca__search_library","rawInput":{"query":"cryo"}}"#,
            r#"{"type":"tool_call_update","toolCallId":"c1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"共 3 篇"}}]}"#,
            r#"{"type":"tool_call","toolCallId":"c2","toolName":"use_tool","rawInput":{"tool_name":"paperca__open_paper","tool_input":{"paper_id":141,"page":2}}}"#,
            r#"{"type":"text","data":"有 3 篇"}"#,
            r#"{"type":"end","stopReason":"end_turn","sessionId":"s-9","usage":{"input_tokens":5,"output_tokens":2}}"#,
        ] {
            t.line(&serde_json::from_str(l).unwrap(), &emit);
        }
        assert_eq!(t.rec.thread.as_deref(), Some("s-9"));
        assert_eq!(t.rec.text, "我查一下有 3 篇");
        assert_eq!(t.rec.tools[0].name, "search_library");
        assert_eq!((t.rec.tools[1].name.as_str(), &t.rec.tools[1].args["paper_id"]), ("open_paper", &json!(141)));
        let steps = log.lock().unwrap().iter().filter(|e| matches!(e, AgentEvent::Step { .. })).count();
        assert_eq!(steps, 2, "a new step after the tool call");
    }

    #[test]
    fn commands_are_read_only_and_resume() {
        let cfg = ExternalConfig {
            workspace: "/w".into(),
            data_dir: "/d".into(),
            mcp_program: "/app/paperca-app".into(),
            mcp_args: vec!["mcp".into()],
        };
        let (p, a) = cfg.command(Backend::Codex, Some("th-1"), &Choice::default(), "hi", None);
        assert_eq!((p.as_str(), a.as_slice()), ("codex", ["app-server".to_string()].as_slice()));
        let tp = cfg.codex_thread_params(Some("th-1"), &Choice::default());
        assert_eq!((tp["sandbox"].as_str(), tp["approvalPolicy"].as_str(), tp["threadId"].as_str()), (Some("read-only"), Some("never"), Some("th-1")));
        assert_eq!(tp["config"]["mcp_servers.paperca.args"][0], "mcp");
        let (_, g) = cfg.command(Backend::Grok, None, &Choice::default(), "hi", None);
        assert!(g.windows(2).any(|w| w == ["--sandbox", "paperca"]) && g.windows(2).any(|w| w == ["-p", "hi"]));
        let (_, gi) = cfg.command(Backend::Grok, None, &Choice::default(), "hi", Some("[{}]"));
        assert!(gi.windows(2).any(|w| w == ["--prompt-json", "[{}]"]) && !gi.contains(&"-p".to_string()));
        assert!(!g.contains(&"--resume".to_string()) && !g.contains(&"--model".to_string()));
        let chosen = Choice { model: Some("m-1".into()), effort: Some("high".into()) };
        let (_, g) = cfg.command(Backend::Grok, None, &chosen, "hi", None);
        assert!(g.windows(2).any(|w| w == ["--model", "m-1"]) && g.windows(2).any(|w| w == ["--reasoning-effort", "high"]));
        let cp = cfg.codex_thread_params(None, &chosen);
        assert_eq!((cp["model"].as_str(), cp["config"]["model_reasoning_effort"].as_str()), (Some("m-1"), Some("high")));
        assert!(tp["config"].get("model_reasoning_effort").is_none());
        assert!(tp.get("model").is_none());
    }

    #[test]
    fn codex_block_comes_and_goes_without_touching_the_rest() {
        let cfg = ExternalConfig { workspace: "/w".into(), data_dir: "/d".into(), mcp_program: "/app/bin".into(), mcp_args: vec!["mcp".into()] };
        let user = "# mine\nmodel = \"x\"\n\n[mcp_servers.other]\ncommand = \"y\"\n";
        let with = format!("{user}{}", codex_block(&cfg));
        assert!(with.contains("default_tools_approval_mode = \"approve\""));
        let parsed: toml::Value = toml::from_str(&with).unwrap();
        assert_eq!(parsed["mcp_servers"]["paperca"]["args"][0].as_str(), Some("mcp"));
        assert_eq!(without_codex_block(&with), user);
        assert_eq!(without_codex_block(user), user);
    }

    #[test]
    fn workspace_files() {
        let dir = std::env::temp_dir().join(format!("paperca-ext-{}", std::process::id()));
        let cfg = ExternalConfig { workspace: dir.clone(), data_dir: "/d/x".into(), mcp_program: "/app/bin".into(), mcp_args: vec!["mcp".into()] };
        cfg.prepare().unwrap();
        assert!(dir.join(".agents/skills/paperca-library/SKILL.md").exists());
        assert!(dir.join(".grok/skills/paperca-library/SKILL.md").exists());
        let sb = std::fs::read_to_string(dir.join(".grok/sandbox.toml")).unwrap();
        assert!(sb.contains("extends = \"read-only\"") && sb.contains("/d/x/.env"));
        let mcp: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["paperca"]["args"][0], "mcp");
        let _ = std::fs::remove_dir_all(dir);
    }
}

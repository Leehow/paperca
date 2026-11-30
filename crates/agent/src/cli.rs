//! The external agents' command line tools on this Mac, for the settings: where each one is,
//! its version, the newest release, and running its own updater. Codex's newest release comes
//! from the npm registry (`@openai/codex`); Grok Build answers `grok update --check --json`.
//! The models each one offers: Codex's app server answers `model/list`; `grok models` prints
//! them.

use crate::external::{Backend, search_path};
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const UPDATE_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Serialize)]
pub struct CliInfo {
    pub id: &'static str,
    /// The program found on the search path, if any.
    pub path: Option<String>,
    /// `codex --version` / `grok --version`, the version number only.
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CliLatest {
    pub latest: Option<String>,
    /// `version` is at least `latest`.
    pub up_to_date: Option<bool>,
    pub error: Option<String>,
}

/// Where the program is on the search path (the app's own, with the usual install folders).
pub fn locate(b: Backend) -> Option<PathBuf> {
    crate::external::locate(b)
}

fn command(b: Backend) -> Option<Command> {
    let mut c = Command::new(locate(b)?);
    c.env("PATH", search_path()).stdin(Stdio::null()).kill_on_drop(true);
    crate::external::no_window(&mut c);
    Some(c)
}

async fn output(mut c: Command, limit: Duration) -> Result<std::process::Output, String> {
    match tokio::time::timeout(limit, c.output()).await {
        Ok(Ok(o)) => Ok(o),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("超时".into()),
    }
}

/// The version number in `codex-cli 0.163.0` / `grok 1.0.62 (1474f9c)`: the first word that
/// starts with a digit.
fn version_in(text: &str) -> Option<String> {
    text.split_whitespace().find(|w| w.starts_with(|c: char| c.is_ascii_digit())).map(str::to_string)
}

/// Is `a` at least `b`, comparing dotted numbers (a pre-release suffix is ignored).
fn at_least(a: &str, b: &str) -> bool {
    let nums = |s: &str| -> Vec<u64> { s.split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect() };
    nums(a) >= nums(b)
}

pub async fn info(b: Backend) -> CliInfo {
    let path = locate(b).map(|p| p.to_string_lossy().into_owned());
    let mut version = None;
    if let Some(mut c) = command(b) {
        c.arg("--version");
        if let Ok(o) = output(c, CHECK_TIMEOUT).await {
            version = version_in(&String::from_utf8_lossy(&o.stdout));
        }
    }
    CliInfo { id: b.as_str(), path, version }
}

async fn latest_version(b: Backend) -> Result<String, String> {
    match b {
        Backend::Codex => {
            let c = reqwest::Client::builder().timeout(CHECK_TIMEOUT).build().map_err(|e| e.to_string())?;
            let v: Value = c
                .get("https://registry.npmjs.org/@openai/codex/latest")
                .send()
                .await
                .map_err(|e| e.without_url().to_string())?
                .json()
                .await
                .map_err(|e| e.without_url().to_string())?;
            v["version"].as_str().map(str::to_string).ok_or_else(|| "npm 没有给出版本号".into())
        }
        Backend::Grok => {
            let mut c = command(b).ok_or("没有找到 grok")?;
            c.args(["update", "--check", "--json"]);
            let o = output(c, CHECK_TIMEOUT).await?;
            let v: Value = serde_json::from_slice(&o.stdout).map_err(|_| "grok update --check 没有给出结果".to_string())?;
            if let Some(e) = v["error"].as_str() {
                return Err(e.to_string());
            }
            v["latestVersion"].as_str().map(str::to_string).ok_or_else(|| "grok 没有给出最新版本".into())
        }
    }
}

/// The newest release, compared with the installed `version`.
pub async fn latest(b: Backend, version: Option<&str>) -> CliLatest {
    match latest_version(b).await {
        Ok(l) => CliLatest { up_to_date: version.map(|v| at_least(v, &l)), latest: Some(l), error: None },
        Err(e) => CliLatest { latest: None, up_to_date: None, error: Some(e) },
    }
}

/// Run the tool's own updater (`codex update`, `grok update`); the new version, or the tail of
/// its output when it failed.
pub async fn update(b: Backend) -> Result<Option<String>, String> {
    let mut c = command(b).ok_or("没有找到这个命令")?;
    c.arg("update");
    let o = output(c, UPDATE_TIMEOUT).await?;
    if !o.status.success() {
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let tail: Vec<&str> = text.lines().rev().filter(|l| !l.trim().is_empty()).take(4).collect();
        return Err(tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
    }
    Ok(info(b).await.version)
}

/// A model the tool can answer with.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CliModel {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// The tool's own default.
    pub default: bool,
    /// Reasoning efforts it takes, lightest first (empty: none to choose).
    pub efforts: Vec<String>,
    /// The effort it uses when none is chosen, if the tool says.
    pub default_effort: Option<String>,
}

/// Grok's effort levels (its docs: low, medium, high, xhigh; a model without reasoning
/// effort ignores them). `grok models` does not list them per model.
const GROK_EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];

/// The models `b` offers to the signed-in account.
pub async fn models(b: Backend) -> Result<Vec<CliModel>, String> {
    match b {
        Backend::Codex => tokio::time::timeout(CHECK_TIMEOUT, codex_models()).await.map_err(|_| "Codex 没有及时列出模型".to_string())?,
        Backend::Grok => {
            let mut c = command(b).ok_or("没有找到 grok")?;
            c.arg("models");
            let o = output(c, CHECK_TIMEOUT).await?;
            let list = grok_models(&String::from_utf8_lossy(&o.stdout));
            if list.is_empty() {
                let err = String::from_utf8_lossy(&o.stderr);
                return Err(err.lines().find(|l| !l.trim().is_empty()).unwrap_or("grok models 没有列出模型（登录了吗？）").to_string());
            }
            Ok(list)
        }
    }
}

async fn codex_models() -> Result<Vec<CliModel>, String> {
    let mut c = command(Backend::Codex).ok_or("没有找到 codex")?;
    c.arg("app-server").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().ok_or("codex 没有输入")?;
    for m in [
        serde_json::json!({ "id": 1, "method": "initialize", "params": { "clientInfo": { "name": "paperca", "version": env!("CARGO_PKG_VERSION") } } }),
        serde_json::json!({ "method": "initialized" }),
        serde_json::json!({ "id": 2, "method": "model/list", "params": {} }),
    ] {
        stdin.write_all(format!("{m}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    }
    stdin.flush().await.map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("codex 没有输出")?).lines();
    while let Some(l) = lines.next_line().await.map_err(|e| e.to_string())? {
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        if v["id"] != 2 {
            continue;
        }
        let _ = child.kill().await;
        if let Some(e) = v["error"]["message"].as_str() {
            return Err(e.to_string());
        }
        return Ok(codex_model_list(&v["result"]));
    }
    Err("Codex 没有列出模型".into())
}

fn codex_model_list(result: &Value) -> Vec<CliModel> {
    result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["hidden"] != true)
        .filter_map(|m| {
            let id = m["model"].as_str().or_else(|| m["id"].as_str())?.to_string();
            let efforts = m["supportedReasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| e["reasoningEffort"].as_str().map(str::to_string)).collect();
            Some(CliModel {
                name: m["displayName"].as_str().unwrap_or(&id).to_string(),
                description: m["description"].as_str().map(str::to_string),
                default: m["isDefault"] == true,
                efforts,
                default_effort: m["defaultReasoningEffort"].as_str().map(str::to_string),
                id,
            })
        })
        .collect()
}

/// The list `grok models` prints: one model a line under "Available models:", `*` marking the
/// default.
fn grok_models(text: &str) -> Vec<CliModel> {
    text.lines()
        .skip_while(|l| !l.trim_start().starts_with("Available models"))
        .skip(1)
        .filter_map(|l| {
            let l = l.trim();
            let (default, rest) = match l.chars().next()? {
                '*' => (true, &l[1..]),
                '-' => (false, &l[1..]),
                _ => return None,
            };
            let id = rest.split_whitespace().next()?.to_string();
            let efforts = GROK_EFFORTS.map(str::to_string).to_vec();
            Some(CliModel { name: id.clone(), description: None, default, efforts, default_effort: None, id })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_numbers() {
        assert_eq!(version_in("codex-cli 0.163.0\n").as_deref(), Some("0.163.0"));
        assert_eq!(version_in("grok 1.0.62 (1474f9cbdd91)").as_deref(), Some("1.0.62"));
        assert!(at_least("0.165.0", "0.165.0"));
        assert!(at_least("1.0.70", "1.0.62"));
        assert!(!at_least("0.163.0", "0.165.0"));
        assert!(!at_least("1.0.9", "1.0.10"));
    }

    #[test]
    fn model_lists() {
        let g = grok_models("You are logged in.\n\nDefault model: grok-4.7\n\nAvailable models:\n  * grok-4.7 (default)\n  - grok-4.6\n");
        assert_eq!(g.iter().map(|m| (m.id.as_str(), m.default)).collect::<Vec<_>>(), [("grok-4.7", true), ("grok-4.6", false)]);
        let r = serde_json::json!({ "data": [
            { "id": "a", "model": "a", "displayName": "A", "description": "d", "hidden": false, "isDefault": true,
              "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }], "defaultReasoningEffort": "low" },
            { "id": "h", "model": "h", "hidden": true, "isDefault": false },
        ] });
        let c = codex_model_list(&r);
        let want = CliModel {
            id: "a".into(),
            name: "A".into(),
            description: Some("d".into()),
            default: true,
            efforts: vec!["low".into(), "high".into()],
            default_effort: Some("low".into()),
        };
        assert_eq!(c, [want]);
        assert_eq!(g[0].efforts.len(), 4);
    }
}

//! Lifecycle of the `llama-server` (llama.cpp) sidecar: model install, on-demand start on a
//! free localhost port, health wait, idle shutdown. All layers go to the GPU (`-ngl 99`):
//! Metal on macOS; on Windows a CUDA or Vulkan build of llama.cpp (a CPU-only build ignores
//! the flag).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::error::{ChooserError, Result};

/// sha256 of the Qwen3-1.7B GGUF (also the Ollama blob file name).
pub const QWEN3_1_7B_SHA256: &str =
    "3d0b790534fe4b79525fc3692950408dca41171676ed7e21db57af5c65ef6ab6";
const MODEL_FILE: &str = "qwen3-1.7b.gguf";

#[derive(Debug, Clone)]
pub struct SidecarConfig {
    /// `llama-server` binary. None = auto-discover.
    pub binary: Option<PathBuf>,
    /// Directory holding `models/` and `logs/`. None = `<OS data dir>/paperca`.
    pub app_data_dir: Option<PathBuf>,
    /// Where to copy the GGUF from on first use. None = the Ollama blob.
    /// We only read the file; Ollama itself is never run.
    pub model_source: Option<PathBuf>,
    /// Use this GGUF directly (skips the copy and checksum).
    pub model_path_override: Option<PathBuf>,
    pub idle_timeout: Duration,
    /// Total context tokens (llama-server splits it across slots).
    pub ctx: u32,
    /// Concurrent slots.
    pub parallel: u32,
    pub extra_args: Vec<String>,
    pub health_timeout: Duration,
}

impl Default for SidecarConfig {
    fn default() -> Self {
        Self {
            binary: None,
            app_data_dir: None,
            model_source: None,
            model_path_override: None,
            idle_timeout: Duration::from_secs(5 * 60),
            ctx: 8192,
            parallel: 4,
            extra_args: vec![],
            health_timeout: Duration::from_secs(90),
        }
    }
}

impl SidecarConfig {
    pub fn app_data(&self) -> PathBuf {
        self.app_data_dir
            .clone()
            .unwrap_or_else(|| dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("paperca"))
    }

    fn model_source(&self) -> PathBuf {
        self.model_source.clone().unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_default()
                .join(".ollama/models/blobs")
                .join(format!("sha256-{QWEN3_1_7B_SHA256}"))
        })
    }
}

/// The program's file name.
const BINARY: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

/// Find `llama-server` in explicit config, `PAPERCA_LLAMA_SERVER`,
/// `<app data>/llama.cpp/` (an unpacked release), then PATH.
pub fn discover_binary(cfg: &SidecarConfig) -> Result<PathBuf> {
    if let Some(b) = &cfg.binary {
        return Ok(b.clone());
    }
    if let Some(e) = std::env::var_os("PAPERCA_LLAMA_SERVER") {
        return Ok(PathBuf::from(e));
    }
    let own = cfg.app_data().join("llama.cpp");
    let path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    for d in [own.clone(), own.join("bin")].into_iter().chain(path) {
        let p = d.join(BINARY);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(ChooserError::BinaryNotFound(own))
}

/// Make sure `<app data>/models/qwen3-1.7b.gguf` exists and is verified.
pub async fn ensure_model(cfg: &SidecarConfig) -> Result<PathBuf> {
    if let Some(p) = &cfg.model_path_override {
        return Ok(p.clone());
    }
    let dir = cfg.app_data().join("models");
    let dest = dir.join(MODEL_FILE);
    let marker = dir.join(format!("{MODEL_FILE}.verified"));
    // The marker records "<sha256> <size>"; trust it while the size still matches.
    if let (Ok(m), Ok(meta)) =
        (tokio::fs::read_to_string(&marker).await, tokio::fs::metadata(&dest).await)
    {
        if m.trim() == format!("{QWEN3_1_7B_SHA256} {}", meta.len()) {
            return Ok(dest);
        }
    }
    let src = cfg.model_source();
    if tokio::fs::metadata(&src).await.is_err() {
        return Err(ChooserError::ModelSourceMissing(src));
    }
    tokio::fs::create_dir_all(&dir).await?;
    let part = dir.join(format!("{MODEL_FILE}.part"));
    let (dest2, part2, marker2) = (dest.clone(), part, marker);
    tokio::task::spawn_blocking(move || -> Result<()> {
        use std::io::{Read, Write};
        let mut r = std::fs::File::open(&src)?;
        let mut w = std::fs::File::create(&part2)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 4 << 20];
        let mut total = 0u64;
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            w.write_all(&buf[..n])?;
            total += n as u64;
        }
        w.sync_all()?;
        let got: String = h.finalize().iter().map(|x| format!("{x:02x}")).collect();
        if got != QWEN3_1_7B_SHA256 {
            let _ = std::fs::remove_file(&part2);
            return Err(ChooserError::ModelChecksum { expected: QWEN3_1_7B_SHA256.into(), got });
        }
        std::fs::rename(&part2, &dest2)?;
        std::fs::write(&marker2, format!("{QWEN3_1_7B_SHA256} {total}\n"))?;
        Ok(())
    })
    .await
    .map_err(|e| ChooserError::Start(e.to_string()))??;
    Ok(dest)
}

fn pidfile(app_data: &Path) -> PathBuf {
    app_data.join("llama-server.pid")
}

/// Kill a `llama-server` this app started in an earlier process and left behind (the child is
/// orphaned when the app is killed rather than quit). Only the PID recorded in
/// `<app data>/llama-server.pid` is touched, and only while that PID's command line still
/// starts with a program called `llama-server`. Returns whether a process was signalled.
pub fn sweep_orphan(app_data_dir: &Path) -> bool {
    let pf = pidfile(app_data_dir);
    let Ok(raw) = std::fs::read_to_string(&pf) else { return false };
    let _ = std::fs::remove_file(&pf);
    let Ok(pid) = raw.trim().parse::<u32>() else { return false };
    if pid <= 1 || pid == std::process::id() {
        return false;
    }
    if !process_is_llama_server(pid) {
        return false;
    }
    let killed = stop_process(pid);
    if killed {
        tracing::info!(pid, "stopped an orphaned llama-server from an earlier run");
    }
    killed
}

#[cfg(unix)]
fn process_is_llama_server(pid: u32) -> bool {
    let Ok(out) = std::process::Command::new("ps").args(["-p", &pid.to_string(), "-o", "command="]).output() else {
        return false;
    };
    let cmd = String::from_utf8_lossy(&out.stdout);
    let program = cmd.split_whitespace().next().unwrap_or("");
    Path::new(program).file_name().is_some_and(|n| n == BINARY)
}

#[cfg(unix)]
fn stop_process(pid: u32) -> bool {
    std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).status().is_ok_and(|s| s.success())
}

/// `tasklist` names the image of a live PID (CSV: `"llama-server.exe","1234",…`).
#[cfg(windows)]
fn process_is_llama_server(pid: u32) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().any(|l| l.split(',').next().is_some_and(|image| image.trim_matches('"').eq_ignore_ascii_case(BINARY)))
}

#[cfg(windows)]
fn stop_process(pid: u32) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

struct Running {
    child: Child,
    base_url: String,
}

struct Inner {
    cfg: SidecarConfig,
    running: Mutex<Option<Running>>,
    inflight: AtomicUsize,
    last_used: std::sync::Mutex<Instant>,
    monitor_started: AtomicBool,
    http: reqwest::Client,
}

/// Handle to the lazily started sidecar. Cheap to clone; clones share one
/// server process. The child is killed when the last handle is dropped.
#[derive(Clone)]
pub struct Sidecar {
    inner: Arc<Inner>,
}

/// Keeps the sidecar from idling out while a request is in flight.
pub struct Lease {
    pub base_url: String,
    inner: Arc<Inner>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        *self.inner.last_used.lock().unwrap() = Instant::now();
        self.inner.inflight.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Sidecar {
    pub fn new(cfg: SidecarConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg,
                running: Mutex::new(None),
                inflight: AtomicUsize::new(0),
                last_used: std::sync::Mutex::new(Instant::now()),
                monitor_started: AtomicBool::new(false),
                // Only `/health` probes go through this client.
                http: reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(5))
                    .build()
                    .unwrap_or_default(),
            }),
        }
    }

    pub fn config(&self) -> &SidecarConfig {
        &self.inner.cfg
    }

    /// Start the server if needed and return a lease on it.
    pub async fn acquire(&self) -> Result<Lease> {
        let mut guard = self.inner.running.lock().await;
        // Reap a dead child so we restart instead of talking to nothing.
        if let Some(r) = guard.as_mut() {
            if r.child.try_wait()?.is_some() {
                *guard = None;
            }
        }
        if guard.is_none() {
            *guard = Some(self.start().await?);
            self.spawn_monitor();
        }
        let base_url = guard.as_ref().unwrap().base_url.clone();
        self.inner.inflight.fetch_add(1, Ordering::SeqCst);
        Ok(Lease { base_url, inner: self.inner.clone() })
    }

    pub async fn is_running(&self) -> bool {
        self.inner.running.lock().await.is_some()
    }

    /// Stop the server now (no-op if not running).
    pub async fn stop(&self) {
        if let Some(mut r) = self.inner.running.lock().await.take() {
            let _ = r.child.kill().await;
            let _ = std::fs::remove_file(pidfile(&self.inner.cfg.app_data()));
        }
    }

    async fn start(&self) -> Result<Running> {
        let cfg = &self.inner.cfg;
        let bin = discover_binary(cfg)?;
        let model = ensure_model(cfg).await?;
        sweep_orphan(&cfg.app_data());
        let port = free_port()?;
        let logs = cfg.app_data().join("logs");
        tokio::fs::create_dir_all(&logs).await?;
        let log_path = logs.join("llama-server.log");
        let log = std::fs::File::create(&log_path)?;
        let mut cmd = Command::new(&bin);
        cmd.arg("-m")
            .arg(&model)
            .args(["-ngl", "99", "--no-webui", "--host", "127.0.0.1"])
            .args(["--port", &port.to_string()])
            .args(["-c", &cfg.ctx.to_string()])
            .args(["--parallel", &cfg.parallel.to_string()])
            .args(&cfg.extra_args)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true);
        // Windows: a console program started by a GUI app would open a console window.
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        // macOS: the bundle keeps its dylibs in ../lib. (Windows finds DLLs next to the exe.)
        #[cfg(target_os = "macos")]
        if let Some(lib) = bin.parent().and_then(|b| b.parent()).map(|p| p.join("lib")) {
            if lib.is_dir() {
                let mut v = lib.into_os_string();
                if let Some(old) = std::env::var_os("DYLD_LIBRARY_PATH") {
                    v.push(":");
                    v.push(old);
                }
                cmd.env("DYLD_LIBRARY_PATH", v);
            }
        }
        let mut child =
            cmd.spawn().map_err(|e| ChooserError::Start(format!("{}: {e}", bin.display())))?;
        if let Some(pid) = child.id() {
            let _ = std::fs::write(pidfile(&cfg.app_data()), pid.to_string());
        }
        let base_url = format!("http://127.0.0.1:{port}");
        let deadline = Instant::now() + cfg.health_timeout;
        loop {
            if let Some(status) = child.try_wait()? {
                return Err(ChooserError::Start(format!(
                    "exited early with {status}; see {}",
                    log_path.display()
                )));
            }
            if let Ok(r) = self.inner.http.get(format!("{base_url}/health")).send().await {
                if r.status().is_success() {
                    break;
                }
            }
            if Instant::now() > deadline {
                let _ = child.kill().await;
                let _ = std::fs::remove_file(pidfile(&cfg.app_data()));
                return Err(ChooserError::HealthTimeout(cfg.health_timeout.as_secs(), log_path));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        tracing::info!(port, "llama-server up");
        Ok(Running { child, base_url })
    }

    fn spawn_monitor(&self) {
        if self.inner.monitor_started.swap(true, Ordering::SeqCst) {
            return;
        }
        // Weak so the monitor never keeps the sidecar (and its child) alive.
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let Some(inner) = weak.upgrade() else { break };
                let mut guard = inner.running.lock().await;
                let idle = inner.last_used.lock().unwrap().elapsed() >= inner.cfg.idle_timeout;
                if guard.is_some() && idle && inner.inflight.load(Ordering::SeqCst) == 0 {
                    if let Some(mut r) = guard.take() {
                        let _ = r.child.kill().await;
                        let _ = std::fs::remove_file(pidfile(&inner.cfg.app_data()));
                        tracing::info!("llama-server stopped (idle)");
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("paperca-sweep-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sweep_without_pidfile_does_nothing() {
        assert!(!sweep_orphan(&tmp("none")));
    }

    #[cfg(unix)]
    #[test]
    fn sweep_leaves_other_programs_alone() {
        let d = tmp("other");
        let mut other = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        std::fs::write(pidfile(&d), other.id().to_string()).unwrap();
        assert!(!sweep_orphan(&d));
        assert!(other.try_wait().unwrap().is_none(), "an unrelated process must survive");
        assert!(!pidfile(&d).exists());
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn sweep_kills_a_process_named_llama_server() {
        let d = tmp("orphan");
        let mut p = std::process::Command::new("bash")
            .args(["-c", "exec -a llama-server sleep 30"])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(pidfile(&d), p.id().to_string()).unwrap();
        assert!(sweep_orphan(&d));
        assert!(p.wait().is_ok());
    }

    /// A long `ping` stands in for a server; copied as `llama-server.exe` it is one by name.
    #[cfg(windows)]
    fn pinger(exe: &Path) -> std::process::Child {
        std::process::Command::new(exe).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn sweep_leaves_other_programs_alone() {
        let d = tmp("other");
        let mut other = pinger(Path::new(r"C:\Windows\System32\PING.EXE"));
        std::fs::write(pidfile(&d), other.id().to_string()).unwrap();
        assert!(!sweep_orphan(&d));
        assert!(other.try_wait().unwrap().is_none(), "an unrelated process must survive");
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn sweep_kills_a_process_named_llama_server() {
        let d = tmp("orphan");
        let exe = d.join(BINARY);
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &exe).unwrap();
        let mut p = pinger(&exe);
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(pidfile(&d), p.id().to_string()).unwrap();
        assert!(sweep_orphan(&d));
        assert!(p.wait().is_ok());
        // Not left behind: a file called llama-server.exe in the temp folder.
        let _ = std::fs::remove_dir_all(&d);
    }
}

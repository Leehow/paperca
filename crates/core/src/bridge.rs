//! A local channel into the running app: processes the app does not own — the MCP server an
//! external agent starts — ask it to open a paper or to run a library tool. The agent's
//! sandbox keeps that server away from the key file; the app, outside it, does the work. One
//! JSON object per line in, one JSON object per line back. The channel is a Unix socket
//! (`<data dir>/app.sock`) on macOS and a named pipe named after the data dir on Windows.

use futures::future::BoxFuture;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Longer than any tool call (a semantic search embeds the query).
const REPLY_TIMEOUT: Duration = Duration::from_secs(120);

#[cfg(unix)]
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("app.sock")
}

/// `\\.\pipe\paperca-<hash of the data dir>`: one app per data dir, like the socket file.
/// FNV-1a over the lower-cased path, so the app and the MCP server (any build) agree.
#[cfg(windows)]
pub fn socket_path(data_dir: &Path) -> PathBuf {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data_dir.to_string_lossy().to_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    PathBuf::from(format!(r"\\.\pipe\paperca-{h:016x}"))
}

/// One request to the running app and its reply. `Err` with a reason when it is not running.
pub fn request(data_dir: &Path, msg: &Value) -> Result<Value, String> {
    let reply = exchange(&socket_path(data_dir), format!("{msg}\n"))?;
    serde_json::from_str(reply.trim()).map_err(|e| format!("应用的回复看不懂：{e}"))
}

#[cfg(unix)]
fn exchange(path: &Path, line: String) -> Result<String, String> {
    let mut s = std::os::unix::net::UnixStream::connect(path).map_err(|_| "Paperca 应用没有在运行".to_string())?;
    s.set_read_timeout(Some(REPLY_TIMEOUT)).ok();
    s.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(&s).read_line(&mut reply).map_err(|e| e.to_string())?;
    Ok(reply)
}

/// A pipe client is a plain file; it has no read timeout, so the exchange runs on its own
/// thread and is given up after [`REPLY_TIMEOUT`].
#[cfg(windows)]
fn exchange(path: &Path, line: String) -> Result<String, String> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let mut tries = 0;
    let mut f = loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(path) {
            Ok(f) => break f,
            // Every instance is serving someone: the server makes a new one at once.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return Err("Paperca 应用没有在运行".to_string()),
        }
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = f.write_all(line.as_bytes()).map_err(|e| e.to_string()).and_then(|_| {
            let mut reply = String::new();
            BufReader::new(&f).read_line(&mut reply).map(|_| reply).map_err(|e| e.to_string())
        });
        let _ = tx.send(r);
    });
    rx.recv_timeout(REPLY_TIMEOUT).map_err(|_| "应用没有回复".to_string())?
}

/// Ask the running app to open `paper` (at `page`).
pub fn send_open(data_dir: &Path, paper: i64, page: Option<u32>) -> Result<(), String> {
    let r = request(data_dir, &json!({ "open_paper": { "paper_id": paper, "page": page } }))?;
    match r["error"].as_str() {
        Some(e) => Err(e.to_string()),
        None => Ok(()),
    }
}

/// Answers one request (the reply object).
pub type Handler = std::sync::Arc<dyn Fn(Value) -> BoxFuture<'static, Value> + Send + Sync>;

/// Listen for requests until the process ends.
#[cfg(unix)]
pub async fn listen(data_dir: PathBuf, handle: Handler) -> std::io::Result<()> {
    let path = socket_path(&data_dir);
    // A socket file left by a previous run: only one app runs (single instance), so remove it.
    let _ = std::fs::remove_file(&path);
    let listener = tokio::net::UnixListener::bind(&path)?;
    loop {
        let (stream, _) = listener.accept().await?;
        let (r, w) = stream.into_split();
        tokio::spawn(serve(r, w, handle.clone()));
    }
}

/// Listen for requests until the process ends. A pipe instance serves one client; a new one
/// is created before that client is served, so the next can connect meanwhile.
#[cfg(windows)]
pub async fn listen(data_dir: PathBuf, handle: Handler) -> std::io::Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let path = socket_path(&data_dir);
    let mut server = ServerOptions::new().first_pipe_instance(true).create(&path)?;
    loop {
        server.connect().await?;
        let client = std::mem::replace(&mut server, ServerOptions::new().create(&path)?);
        let (r, w) = tokio::io::split(client);
        tokio::spawn(serve(r, w, handle.clone()));
    }
}

/// Answer one client's lines until it hangs up.
async fn serve(r: impl tokio::io::AsyncRead + Unpin, mut w: impl tokio::io::AsyncWrite + Unpin, handle: Handler) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut lines = tokio::io::BufReader::new(r).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(v) => handle(v).await,
            Err(e) => json!({ "error": format!("bad request: {e}") }),
        };
        if w.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn open_goes_through_the_socket() {
        let dir = std::env::temp_dir().join(format!("paperca-bridge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(send_open(&dir, 1, None).is_err(), "nothing listening");
        let got = Arc::new(Mutex::new(Vec::new()));
        let g2 = got.clone();
        let d2 = dir.clone();
        let handler: Handler = Arc::new(move |v: Value| {
            g2.lock().unwrap().push(v.clone());
            Box::pin(async move { if v.get("tool").is_some() { json!({"content": "x"}) } else { json!({"ok": true}) } })
        });
        tokio::spawn(async move { listen(d2, handler).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let d3 = dir.clone();
        tokio::task::spawn_blocking(move || send_open(&d3, 7, Some(3))).await.unwrap().unwrap();
        assert_eq!(got.lock().unwrap()[0]["open_paper"]["page"], 3);
        let d4 = dir.clone();
        let r = tokio::task::spawn_blocking(move || request(&d4, &json!({"tool": {"name": "t"}}))).await.unwrap().unwrap();
        assert_eq!(r["content"], "x");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

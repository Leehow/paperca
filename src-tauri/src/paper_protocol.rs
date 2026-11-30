//! `paper://localhost/<sha256>`: streams the bytes of a library PDF to the webview's native
//! PDF view. Only blob hashes that map to a present file in the database are served, so the
//! webview gets no filesystem access. HTTP Range is supported (WebKit asks for byte ranges
//! when it renders big PDFs). The reader page fetches the bytes for pdf.js, so responses
//! allow cross-origin reads.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use tauri::http::{Response, StatusCode, header};

type Reply = Response<Vec<u8>>;

fn reply(status: StatusCode) -> tauri::http::response::Builder {
    Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-store")
        // The page (tauri://localhost) fetches these bytes for pdf.js: a cross-origin read.
        // Only this app's webview can reach the `paper:` scheme.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
}

fn plain(status: StatusCode, msg: &str) -> Reply {
    reply(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(msg.as_bytes().to_vec())
        .unwrap()
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// One satisfiable byte range `(start, end_inclusive)` of a `len`-byte file; `Err` = 416.
/// Only the first range of a multi-range request is honoured.
fn parse_range(h: &str, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = h.trim().strip_prefix("bytes=") else {
        return Ok(None); // unknown unit: ignore the header, serve everything
    };
    let first = spec.split(',').next().unwrap_or("").trim();
    let Some((a, b)) = first.split_once('-') else {
        return Ok(None);
    };
    let (a, b) = (a.trim(), b.trim());
    if len == 0 {
        return Err(());
    }
    let (start, end) = if a.is_empty() {
        // suffix: the last `b` bytes
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        (len.saturating_sub(n), len - 1)
    } else {
        let start: u64 = a.parse().map_err(|_| ())?;
        let end = if b.is_empty() { len - 1 } else { b.parse::<u64>().map_err(|_| ())?.min(len - 1) };
        (start, end)
    };
    if start > end || start >= len {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// `/fig/<sha256>/<n>.jpg` or `<n>.s.jpg`: a stored picture of a paper (crates/core/src/figures.rs).
/// `lookup` maps (hash, n, small) to the file; unknown names are 404.
pub fn serve_figure(method: &str, path: &str, lookup: impl Fn(&str, u32, bool) -> Option<PathBuf>) -> Reply {
    if method != "GET" && method != "HEAD" {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    let parsed = path.strip_prefix("/fig/").and_then(|r| r.split_once('/')).and_then(|(sha, file)| {
        let (stem, small) = match file.strip_suffix(".s.jpg") {
            Some(s) => (s, true),
            None => (file.strip_suffix(".jpg")?, false),
        };
        Some((sha.to_ascii_lowercase(), stem.parse::<u32>().ok()?, small))
    });
    let Some((sha, n, small)) = parsed.filter(|(sha, ..)| is_sha256(sha)) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let Some(bytes) = lookup(&sha, n, small).and_then(|f| std::fs::read(f).ok()) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::CACHE_CONTROL, "private, max-age=600")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(if method == "HEAD" { Vec::new() } else { bytes })
        .unwrap()
}

/// Serves `path` (the request URL path, e.g. `/<sha>`) for a GET/HEAD. `lookup` maps a blob
/// hash to a readable file.
pub fn serve(
    method: &str,
    path: &str,
    range: Option<&str>,
    lookup: impl Fn(&str) -> Option<PathBuf>,
) -> Reply {
    if method != "GET" && method != "HEAD" {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    let sha = path.trim_start_matches('/').to_ascii_lowercase();
    if !is_sha256(&sha) {
        return plain(StatusCode::NOT_FOUND, "not found");
    }
    let Some(file) = lookup(&sha) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let mut f = match std::fs::File::open(&file) {
        Ok(f) => f,
        // macOS privacy settings (Desktop/Documents/Downloads) refuse the read.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return plain(StatusCode::FORBIDDEN, "access denied by macOS privacy settings");
        }
        Err(_) => return plain(StatusCode::NOT_FOUND, "file is gone"),
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "stat failed");
    };
    let head = method == "HEAD";
    let (status, start, end) = match range.map(|h| parse_range(h, len)) {
        None | Some(Ok(None)) => (StatusCode::OK, 0, len.saturating_sub(1)),
        Some(Ok(Some((s, e)))) => (StatusCode::PARTIAL_CONTENT, s, e),
        Some(Err(())) => {
            return reply(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .body(Vec::new())
                .unwrap();
        }
    };
    let n = if len == 0 { 0 } else { end - start + 1 };
    let mut b = reply(status)
        .header(header::CONTENT_TYPE, "application/pdf")
        .header(header::CONTENT_LENGTH, n);
    if status == StatusCode::PARTIAL_CONTENT {
        b = b.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    let mut body = Vec::new();
    if !head && n > 0 && (f.seek(SeekFrom::Start(start)).is_err() || f.take(n).read_to_end(&mut body).is_err()) {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "read failed");
    }
    b.body(body).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("paper-proto-{}-{tag}.pdf", std::process::id()));
        std::fs::write(&p, b"0123456789").unwrap();
        p
    }

    #[test]
    fn figures_are_served_by_name_only() {
        let file = fixture("fig");
        let sha = "b".repeat(64);
        let f = file.clone();
        let get = move |path: &str| {
            let (f, s) = (f.clone(), sha.clone());
            serve_figure("GET", path, move |q, n, small| (q == s && n == 2 && small).then(|| f.clone()))
        };
        let ok = get(&format!("/fig/{}/2.s.jpg", "b".repeat(64)));
        assert_eq!(ok.status(), 200);
        assert_eq!(ok.headers()[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(get(&format!("/fig/{}/2.jpg", "b".repeat(64))).status(), 404);
        assert_eq!(get(&format!("/fig/{}/x/2.s.jpg", "b".repeat(64))).status(), 404);
        assert_eq!(get("/fig/zz/2.s.jpg").status(), 404);
        assert_eq!(get(&format!("/{}", "b".repeat(64))).status(), 404);
        assert_eq!(serve_figure("POST", "/fig/x", |_, _, _| None).status(), 405);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn full_range_and_errors() {
        let file = fixture("a");
        let sha = "a".repeat(64);
        let get = |path: &str, range: Option<&str>| {
            let (f, s) = (file.clone(), sha.clone());
            serve("GET", path, range, move |q| (q == s).then(|| f.clone()))
        };
        let p = format!("/{sha}");
        let r = get(&p, None);
        assert_eq!(r.status(), 200);
        assert_eq!(r.body(), b"0123456789");
        assert_eq!(r.headers()[header::CONTENT_TYPE], "application/pdf");
        assert_eq!(r.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");

        let r = get(&p, Some("bytes=2-4"));
        assert_eq!(r.status(), 206);
        assert_eq!(r.body(), b"234");
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 2-4/10");

        assert_eq!(get(&p, Some("bytes=7-")).body(), b"789");
        assert_eq!(get(&p, Some("bytes=-3")).body(), b"789");
        assert_eq!(get(&p, Some("bytes=8-99")).body(), b"89");

        let r = get(&p, Some("bytes=10-"));
        assert_eq!(r.status(), 416);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes */10");

        // unknown hash, malformed hash, path tricks
        assert_eq!(get(&format!("/{}", "b".repeat(64)), None).status(), 404);
        assert_eq!(get("/../../etc/passwd", None).status(), 404);
        assert_eq!(get("/a.pdf", None).status(), 404);
        assert_eq!(serve("POST", &p, None, |_| None).status(), 405);

        let f2 = file.clone();
        let r = serve("HEAD", &p, None, move |_| Some(f2.clone()));
        assert_eq!((r.status().as_u16(), r.body().len()), (200, 0));
        assert_eq!(r.headers()[header::CONTENT_LENGTH], "10");
        let _ = std::fs::remove_file(file);
    }
}

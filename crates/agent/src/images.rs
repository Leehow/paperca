//! Pictures sent with a message: validated, kept as files in the assistant's data folder
//! (so a stored conversation can show them again, and Codex can be given a path), and turned
//! into each backend's native form. Image bytes are never logged.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use paperca_llm::ImageRef;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

/// Pictures per message.
pub const MAX_IMAGES: usize = 6;
/// One picture, after decoding. The UI downscales to well under this.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// Grok takes the picture inside its command line (`--prompt-json`); macOS refuses arguments
/// plus environment beyond 1 MiB, Windows beyond 32 KiB.
const GROK_ARG_LIMIT: usize = if cfg!(windows) { 24_000 } else { 900_000 };

/// A picture as it comes from the UI.
#[derive(Debug, Clone, Deserialize)]
pub struct ImagePayload {
    /// Base64 of the file bytes (no `data:` prefix).
    pub data: String,
}

/// What the bytes are, from their first bytes (the UI's claim is not trusted):
/// `(mime, file extension)`.
pub fn sniff(b: &[u8]) -> Option<(&'static str, &'static str)> {
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some(("image/png", "png"))
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(("image/jpeg", "jpg"))
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

/// Decode and write `images` into `dir`, named by content (the same picture is one file).
pub fn save(dir: &Path, images: &[ImagePayload]) -> Result<Vec<ImageRef>, String> {
    if images.len() > MAX_IMAGES {
        return Err(format!("一条消息最多带 {MAX_IMAGES} 张图片"));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("准备图片目录失败：{e}"))?;
    let mut out = Vec::new();
    for (i, img) in images.iter().enumerate() {
        let bytes = STANDARD.decode(img.data.trim()).map_err(|_| format!("第 {} 张图片的数据不对", i + 1))?;
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(format!("第 {} 张图片太大（{} MB），请缩小后再发", i + 1, bytes.len() / (1024 * 1024)));
        }
        out.push(store_bytes(dir, &bytes).ok_or_else(|| format!("第 {} 张图片不是支持的格式（PNG、JPEG、WebP、GIF）", i + 1))??);
    }
    Ok(out)
}

/// Write one picture's bytes into `dir` (named by content). `None` when they are not a
/// supported picture. Also how the pages the assistant looked at are kept.
pub fn store_bytes(dir: &Path, bytes: &[u8]) -> Option<Result<ImageRef, String>> {
    let (mime, ext) = sniff(bytes)?;
    let name = format!("{}.{ext}", &format!("{:x}", Sha256::digest(bytes))[..24]);
    let path = dir.join(&name);
    let written = if path.exists() { Ok(()) } else { std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&path, bytes)) };
    Some(written.map(|_| ImageRef { path: path.to_string_lossy().into_owned(), mime: mime.into() }).map_err(|e| format!("保存图片失败：{e}")))
}

/// A picture file on this machine (dropped on the assistant) as base64, to be shrunk by the UI.
pub fn read_file(path: &Path) -> Result<String, String> {
    const MAX: u64 = 30 * 1024 * 1024;
    let len = std::fs::metadata(path).map_err(|e| format!("读不了这个文件：{e}"))?.len();
    if len > MAX {
        return Err("这张图片太大了（超过 30 MB）".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("读不了这个文件：{e}"))?;
    sniff(&bytes).ok_or("这不是支持的图片（PNG、JPEG、WebP、GIF）")?;
    Ok(STANDARD.encode(bytes))
}

/// A stored picture's file name (what the UI asks for): ours, never a path.
pub fn is_stored_name(name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else { return false };
    stem.len() == 24 && stem.bytes().all(|c| c.is_ascii_hexdigit()) && matches!(ext, "png" | "jpg" | "gif" | "webp")
}

/// A stored picture as a `data:` URL, for the UI.
pub fn data_url(dir: &Path, name: &str) -> Result<String, String> {
    if !is_stored_name(name) {
        return Err("不是图片文件名".into());
    }
    let bytes = std::fs::read(dir.join(name)).map_err(|_| "这张图片的文件已经不在了".to_string())?;
    let (mime, _) = sniff(&bytes).ok_or("不是图片")?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

/// The file name of a stored reference.
pub fn file_name(img: &ImageRef) -> String {
    Path::new(&img.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Codex app server `turn/start` input: the text, then a `localImage` item per picture (it
/// reads the file itself).
pub fn codex_input(prompt: &str, images: &[ImageRef]) -> Value {
    let mut items = vec![json!({ "type": "text", "text": prompt })];
    items.extend(images.iter().map(|i| json!({ "type": "localImage", "path": i.path })));
    Value::Array(items)
}

/// Grok `--prompt-json`: ACP content blocks, the text then an `image` block (base64 and
/// MIME type) per picture. Errs when the result would not fit in a command line.
pub fn grok_prompt_json(prompt: &str, images: &[ImageRef]) -> Result<String, String> {
    let mut blocks = vec![json!({ "type": "text", "text": prompt })];
    for i in images {
        let bytes = std::fs::read(&i.path).map_err(|_| "图片文件已经不在了".to_string())?;
        blocks.push(json!({ "type": "image", "data": STANDARD.encode(bytes), "mimeType": i.mime }));
    }
    let s = Value::Array(blocks).to_string();
    if s.len() > GROK_ARG_LIMIT {
        return Err(format!(
            "图片合计约 {} KB，超过 Grok 命令行能带的上限（约 {} KB）。少放几张、截小一点，或改用 Codex / Paperca 回答",
            s.len() / 1024,
            GROK_ARG_LIMIT / 1024
        ));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("paperca-img-{name}-{}", std::process::id()))
    }

    #[test]
    fn saved_by_content_and_checked() {
        let dir = tmp("save");
        let one = ImagePayload { data: STANDARD.encode(PNG) };
        let a = save(&dir, &[one.clone(), one.clone()]).unwrap();
        assert_eq!(a[0], a[1], "the same picture is one file");
        assert_eq!(a[0].mime, "image/png");
        assert!(a[0].path.ends_with(".png"));
        assert_eq!(std::fs::read(&a[0].path).unwrap(), PNG);
        assert!(is_stored_name(&file_name(&a[0])));
        assert!(data_url(&dir, &file_name(&a[0])).unwrap().starts_with("data:image/png;base64,iVBORw0KGgo"));
        assert!(data_url(&dir, "../x.png").is_err());

        let text = ImagePayload { data: STANDARD.encode(b"not a picture") };
        assert!(save(&dir, &[text]).unwrap_err().contains("不是支持的格式"));
        assert!(save(&dir, &[ImagePayload { data: "***".into() }]).is_err());
        assert!(save(&dir, &vec![one; MAX_IMAGES + 1]).unwrap_err().contains("最多"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dropped_files_are_read_only_when_pictures() {
        let dir = tmp("drop");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.png"), PNG).unwrap();
        std::fs::write(dir.join("b.txt"), b"hello hello hello").unwrap();
        assert_eq!(read_file(&dir.join("a.png")).unwrap(), STANDARD.encode(PNG));
        assert!(read_file(&dir.join("b.txt")).is_err());
        assert!(read_file(&dir.join("none.png")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn codex_gets_local_image_items() {
        let imgs = vec![ImageRef { path: "/d/a.png".into(), mime: "image/png".into() }];
        assert_eq!(
            codex_input("看这个", &imgs),
            json!([{ "type": "text", "text": "看这个" }, { "type": "localImage", "path": "/d/a.png" }])
        );
        assert_eq!(codex_input("无图", &[]), json!([{ "type": "text", "text": "无图" }]));
    }

    #[test]
    fn grok_gets_acp_image_blocks_within_the_command_line_limit() {
        let dir = tmp("grok");
        let imgs = save(&dir, &[ImagePayload { data: STANDARD.encode(PNG) }]).unwrap();
        let v: Value = serde_json::from_str(&grok_prompt_json("q", &imgs).unwrap()).unwrap();
        assert_eq!(v[0], json!({ "type": "text", "text": "q" }));
        assert_eq!((v[1]["type"].as_str(), v[1]["mimeType"].as_str()), (Some("image"), Some("image/png")));
        assert_eq!(v[1]["data"], STANDARD.encode(PNG));

        let mut big = PNG.to_vec();
        big.resize(GROK_ARG_LIMIT, 0);
        let big = save(&dir, &[ImagePayload { data: STANDARD.encode(big) }]).unwrap();
        assert!(grok_prompt_json("q", &big).unwrap_err().contains("Grok"));
        let _ = std::fs::remove_dir_all(dir);
    }
}

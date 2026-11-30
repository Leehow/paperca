use super::*;
use paperca_llm::SecretFile;
use paperca_store::Store;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A scratch data directory with its own `.env`, never the real one.
fn core_in(dir: &std::path::Path) -> Core {
    Core::with_store_in(Store::open_in_memory().unwrap(), SecretFile::new(dir.join(".env")), dir.to_path_buf())
}

fn input(name: &str, base_url: &str) -> CustomProviderInput {
    CustomProviderInput {
        id: None,
        name: name.into(),
        base_url: base_url.into(),
        requires_key: true,
        image_input: "unknown".into(),
        models: vec![],
        api_key: Some("sk-secret-1".into()),
    }
}

/// An OpenAI-compatible stand-in: `/models` and `/chat/completions`; logs each request's
/// first line and `authorization` header.
async fn fake_server() -> (String, Arc<Mutex<Vec<(String, Option<String>)>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let log = log2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                    if n == 0 {
                        return;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let len = head
                    .to_lowercase()
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                while buf.len() < head_end + len {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                let first = head.lines().next().unwrap().to_string();
                let auth = head
                    .lines()
                    .find_map(|l| l.to_lowercase().starts_with("authorization:").then(|| l.split_once(':').unwrap().1.trim().to_string()));
                log.lock().unwrap().push((first.clone(), auth));
                let (ctype, body) = if first.contains("/models") {
                    ("application/json", "{\"data\":[{\"id\":\"zeta\"},{\"id\":\"alpha\",\"context_length\":32000}]}".to_string())
                } else {
                    (
                        "text/event-stream",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"pong\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string(),
                    )
                };
                let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: {ctype}\r\nconnection: close\r\n\r\n{body}");
                sock.write_all(resp.as_bytes()).await.ok();
                sock.shutdown().await.ok();
            });
        }
    });
    (base, log)
}

#[test]
fn saved_provider_joins_the_registry_with_its_key_in_env_only() {
    let dir = tempfile::tempdir().unwrap();
    let core = core_in(dir.path());
    let mut i = input("我的网关", "https://gw.example.com/v1/");
    i.image_input = "yes".into();
    i.models = vec![" m-a ".into(), "m-b".into(), "m-a".into(), "".into()];
    let saved = core.save_custom_provider(i).unwrap();
    assert!(saved.id.starts_with("custom-") && saved.id.len() == "custom-".len() + 8);
    assert_eq!(saved.base_url, "https://gw.example.com/v1");
    assert_eq!(saved.models, ["m-a", "m-b"]);
    assert!(saved.has_key);

    // in the provider list next to the built-in ones, marked custom
    let ps = core.providers();
    assert!(ps.iter().any(|p| p.id == "opencode-go" && !p.custom));
    assert!(ps.iter().any(|p| p.id == saved.id && p.custom && p.requires_key && p.name == "我的网关"));
    assert!(core.role_image_input(Role::Agent).is_none());
    core.set_model_role(Role::Agent, &saved.id, "m-a").unwrap();
    let (label, img) = core.role_image_input(Role::Agent).unwrap();
    assert_eq!(label, "我的网关 · m-a");
    assert_eq!(img, ImageInput::Yes);
    assert!(core.onboarding_state().unwrap().providers_with_saved_key.contains(&saved.id));

    // the key is in .env as CUSTOM_<HEX>_API_KEY and nowhere in the database
    let env_name = format!("{}_API_KEY", saved.id.to_uppercase().replace('-', "_"));
    let env = std::fs::read_to_string(dir.path().join(".env")).unwrap();
    assert!(env.contains(&format!("{env_name}=sk-secret-1")), "{env}");
    let rows = core.store().custom_providers().list().unwrap();
    assert!(!format!("{rows:?}").contains("sk-secret-1"));

    // a new Core over the same database loads it again
    let again = Core::with_store_in(core.store().clone(), SecretFile::new(dir.path().join(".env")), dir.path().to_path_buf());
    assert!(again.providers().iter().any(|p| p.id == saved.id && p.custom));
}

#[test]
fn edit_keeps_the_key_unless_a_new_one_is_given_and_validates() {
    let dir = tempfile::tempdir().unwrap();
    let core = core_in(dir.path());
    let a = core.save_custom_provider(input("A", "http://a.test/v1")).unwrap();
    let b = core.save_custom_provider(input("B", "http://b.test/v1")).unwrap();
    assert_ne!(a.id, b.id);

    let mut edit = input("A2", "http://a2.test/v1");
    edit.id = Some(a.id.clone());
    edit.api_key = None;
    let edited = core.save_custom_provider(edit.clone()).unwrap();
    assert_eq!((edited.name.as_str(), edited.base_url.as_str(), edited.has_key), ("A2", "http://a2.test/v1", true));
    let keys = SecretFile::new(dir.path().join(".env"));
    assert_eq!(keys.get(&a.id).unwrap().unwrap().expose(), "sk-secret-1");
    edit.api_key = Some("sk-new".into());
    core.save_custom_provider(edit).unwrap();
    assert_eq!(keys.get(&a.id).unwrap().unwrap().expose(), "sk-new");
    assert_eq!(keys.get(&b.id).unwrap().unwrap().expose(), "sk-secret-1");

    assert!(core.save_custom_provider(input("  ", "http://x/v1")).is_err());
    assert!(core.save_custom_provider(input("X", "ftp://x/v1")).is_err());
    assert!(core.save_custom_provider(input("X", "not a url")).is_err());
    let mut bad = input("X", "http://x/v1");
    bad.image_input = "maybe".into();
    assert!(core.save_custom_provider(bad).is_err());
    let mut ghost = input("X", "http://x/v1");
    ghost.id = Some("deepseek".into());
    assert!(core.save_custom_provider(ghost).is_err(), "a built-in provider is not editable here");
    assert_eq!(core.list_custom_providers().unwrap().len(), 2);
}

#[test]
fn delete_is_refused_while_a_role_uses_it_then_removes_row_and_key() {
    let dir = tempfile::tempdir().unwrap();
    let core = core_in(dir.path());
    let a = core.save_custom_provider(input("A", "http://a.test/v1")).unwrap();
    core.set_model_role(Role::Bulk, &a.id, "m").unwrap();
    let e = core.delete_custom_provider(&a.id).unwrap_err().to_string();
    assert!(e.contains("bulk"), "{e}");
    assert!(core.providers().iter().any(|p| p.id == a.id));

    core.set_model_role(Role::Bulk, "opencode-go", "m").unwrap();
    core.delete_custom_provider(&a.id).unwrap();
    assert!(core.providers().iter().all(|p| p.id != a.id));
    assert!(core.list_custom_providers().unwrap().is_empty());
    assert!(!SecretFile::new(dir.path().join(".env")).has(&a.id).unwrap());
    assert!(core.set_model_role(Role::Agent, &a.id, "m").is_err());
    assert!(core.delete_custom_provider("opencode-go").is_err(), "built-in providers cannot be deleted");
}

#[tokio::test]
async fn fake_server_list_models_and_test_connection() {
    let dir = tempfile::tempdir().unwrap();
    let core = core_in(dir.path());
    let (base, log) = fake_server().await;

    // before saving: the typed key is used, nothing is stored
    let models = core.fetch_custom_models(None, &base, true, Some("sk-typed")).await.unwrap();
    assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["alpha", "zeta"]);
    assert_eq!(models[0].context_window, Some(32000));
    assert!(core.fetch_custom_models(None, &base, true, None).await.is_err(), "needs a key");
    let t = core.probe_custom_provider(None, &base, true, Some("sk-typed"), "alpha").await.unwrap();
    assert!(t.ok, "{:?}", t.error);
    assert!(core.list_custom_providers().unwrap().is_empty());
    assert_eq!(log.lock().unwrap()[0].1.as_deref(), Some("Bearer sk-typed"));

    // saved: its own key is used, and the ordinary commands work on it
    let saved = core.save_custom_provider(input("Fake", &base)).unwrap();
    let again = core.fetch_custom_models(Some(&saved.id), &base, true, None).await.unwrap();
    assert_eq!(again.len(), 2);
    let listed = core.list_models(&saved.id).await.unwrap();
    assert_eq!(listed.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["alpha", "zeta"]);
    let t = core.test_connection(&saved.id, "alpha", None).await.unwrap();
    assert!(t.ok, "{:?}", t.error);
    let log = log.lock().unwrap();
    assert!(log.iter().any(|(l, a)| l.starts_with("POST /v1/chat/completions") && a.as_deref() == Some("Bearer sk-secret-1")));
}

#[tokio::test]
async fn a_provider_with_a_model_list_serves_it_without_the_network() {
    let dir = tempfile::tempdir().unwrap();
    let core = core_in(dir.path());
    let mut i = input("Listed", "http://127.0.0.1:1/v1");
    i.models = vec!["b".into(), "a".into()];
    let saved = core.save_custom_provider(i).unwrap();
    let ids: Vec<_> = core.list_models(&saved.id).await.unwrap().into_iter().map(|m| m.id).collect();
    assert_eq!(ids, ["a", "b"]);
    // the form's fetch still asks the server and reports why it failed
    assert!(core.fetch_custom_models(Some(&saved.id), "http://127.0.0.1:1/v1", true, None).await.is_err());
}

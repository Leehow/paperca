# paperca

Personal paper library: Rust workspace + Tauri 2 + React. Design: `docs/DESIGN.md` (read the relevant section before changing a crate).

- One crate per responsibility (DESIGN §4). Only `crates/store` writes SQL.
- Semantic decisions (is-this-a-paper, doc type, same-work, concept merging) go to an LLM / local chooser or the user — never keyword lists or regex.
- Never send `temperature`/`top_p` to providers. Preserve provider reasoning payloads verbatim across tool-call turns.
- API keys live in `~/Library/Application Support/paperca/.env` (mode 0600, `<PROVIDER_ID>_API_KEY=...`), next to the DB; not the Keychain. Never commit or log keys.
- For repeated macOS development builds, use a stable local signing identity and bundle identifier to preserve folder grants.

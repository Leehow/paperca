# M4 agent IPC contract (Tauri commands and events)

Shared contract between `crates/agent` + `src-tauri` (Rust) and `ui/` (React). Field names are snake_case on the wire. All commands return `Result<T, String>`. Design: DESIGN §10.

## Types

```ts
/** What the user is looking at when they send a message. Sent with every message. */
type AgentContext = {
  view: "library" | "paper";
  /** view == "paper": the paper on screen. */
  paper: { paper_id: number; title: string; page: number; page_count: number } | null;
  /** view == "library": the paper selected in the list, and the search box text. */
  selected_paper_id: number | null;
  search_query: string | null;
  /** All open paper tabs, in order. */
  open_tabs: { paper_id: number; title: string }[];
};

type AgentEvent =
  | { kind: "step"; n: number }                                   // a model call starts (1-based)
  | { kind: "reasoning"; text: string }                           // delta
  | { kind: "text"; text: string }                                // delta of the visible answer
  | { kind: "tool_start"; id: string; name: string; args: unknown }
  | { kind: "tool_end"; id: string; ok: boolean; summary: string } // summary: short Chinese, e.g. "找到 8 篇" / "读了第 3–5 页" / the error
  | { kind: "open_paper"; paper_id: number; page: number | null } // UI action from the `open_paper` tool
  | { kind: "done"; steps: number; tokens_in: number; tokens_out: number; cancelled: boolean }
  | { kind: "error"; message: string };                           // the turn failed; nothing else follows
```

Text deltas of a step that ends in tool calls are still sent (models often say "I'll look this up"); the UI shows them as part of the turn.

## Commands

| command | args | returns |
|---|---|---|
| `agent_send` | `{ session_id: string \| null, text: string, context: AgentContext, backend?: "paperca" \| "codex" \| "grok", images?: { data: string }[], on_event: Channel<AgentEvent> }` | `string` — the session id (new one when `session_id` is null or unknown). Resolves when the turn is finished (after `done` or `error`). One turn at a time per session; a second send while one runs is an error |
| `agent_cancel` | `{ session_id }` | `void` — stops the running turn at the next event; `done` follows with `cancelled: true` |
| `agent_reset` | `{ session_id }` | `void` — drops the session from memory (it stays stored) |
| `agent_sessions` | `{ limit }` | `{ id, title, at }[]` — stored conversations with messages, most recent first |
| `agent_image` | `{ name }` | `string` — a stored picture (a name from `agent_history`'s `images`) as a `data:` URL |
| `agent_history` | `{ session_id }` | `{ q, images?: string[], items: ({ type: "text", text } \| { type: "tool", id, name, args })[] }[]` — a stored conversation for display (the UI context is cut off the questions) |
| `agent_delete` | `{ session_id }` | `void` — deletes the conversation from the database |
| `agent_backends` | — | `{ id: "codex" \| "grok", available, installed }[]` — CLI found on PATH; our skill + MCP server in the user's own setup |
| `agent_install` / `agent_uninstall` | `{ backend }` | `void` — on the user's click: write/remove `~/.codex/skills/paperca-library` or `~/.grok/skills/paperca-library` (marked `.installed-by-paperca`; a same-named skill of someone else's is never touched) and run the CLI's own `mcp add/remove paperca` |

Sessions are kept in the database (`agent_sessions` / `agent_messages`, 2026-10-28): the session id is the row id as a string; each finished turn's messages are appended verbatim (provider reasoning payloads included), a failed turn is not saved, and a session not in memory is loaded back when it is continued. The title is the first question (40 chars).

Behaviour details (crates/agent):
- `images` (base64 of each file, at most 6, 5 MiB each; PNG / JPEG / WebP / GIF by content) go with the message: saved under `<data>/assistant/images/` (named by content hash) and kept in the stored `UserImages` message as paths. Our agent sends them as `image_url` data URLs (a provider with `image_input = "no"` in `providers.toml`, now DeepSeek, is refused with a Chinese error); Codex gets `localImage` items in `turn/start`; Grok gets `--prompt-json` ACP `image` blocks (command-line size limited).
- `agent_send` returns an error without events for an empty message or while the session is answering. When a model call fails, `error` is sent, the command still resolves with the session id, and the turn is dropped from the history (resending the same text does not duplicate it). An unknown session id starts a new session.
- After step 12 the agent is asked once more without tools; that `step` event has `n = 13`.
- All `tool_start` events of a step come first, then the tools run concurrently, so `tool_end` can arrive out of order: match by `id`. `open_paper` is sent before its own `tool_end`.
- Cancellation takes effect at the next stream event; text already produced in that step stays in the history, pending tool calls are dropped. `agent_reset` cancels a running turn first.
- The `AgentContext` is appended to the user message as one line of JSON after 「【界面上下文】」; the system prompt explains the fields.
- A failing tool reports `ok: false` with the Chinese error as `summary`; a paper without any text (no text layer, and OCR read nothing either) is `ok: true`, summary 「这篇没有文字层」. Scanned pages carry OCR text (DESIGN §7.3.1), so a scan normally reads like any other paper.

## External agents: Codex and Grok Build (2026-10-28)

`crates/agent/src/external.rs`. A conversation started with `backend: "codex" | "grok"` is answered by that CLI, headless and read-only, and keeps that backend (stored in `agent_sessions.scope_json`: `{"backend", "thread"}`; the next turn resumes the CLI's own thread).

- Workspace `<data>/assistant/`, rewritten before every turn: `AGENTS.md`, the `paperca-library` skill in `.agents/skills/` (Codex) and `.grok/skills/` (Grok), `.grok/sandbox.toml` (profile `paperca`: extends `read-only`, denies `<data>/.env`), `.mcp.json`.
- Codex: `codex app-server` (JSON-RPC on stdio; `codex exec --json` does not stream text): `initialize` → `thread/start` (or `thread/resume` with `threadId`) with `cwd`, `sandbox: "read-only"`, `approvalPolicy: "never"`, `config: {mcp_servers.paperca.command/args, default_tools_approval_mode: "approve"}` → `turn/start {threadId, input}`; `item/agentMessage/delta` streams the answer, `item/started|completed` carry `commandExecution` / `mcpToolCall` / `webSearch`, `turn/completed` ends the turn (the process is then stopped). Server requests are refused.
- Grok: `grok -p PROMPT --output-format streaming-json --cwd WS --sandbox paperca --permission-mode dontAsk --trust [--resume ID]` (`--trust` lets it start the project's MCP server).
- Their JSON lines become the same `AgentEvent`s (`step` per model round, `tool_start`/`tool_end` for shell, MCP and web-search calls, `text`, `reasoning`, `done`). Cancel kills the process.
- The MCP server is `paperca-app mcp` (or `paperca mcp`): the seven tools below over stdio. Grok starts it inside its sandbox, where the key file is denied, so every call is relayed to the running app over `<data>/app.sock` (`crates/core/src/bridge.rs`: `{"tool": {name, args}}` → `{content, ok}`; `{"open_paper": {...}}`), which runs it with its keys and turns `open_paper` into the `open-paper` window event. With the app closed the server runs tools itself.

## Tools (DESIGN §10.2)

`search_online {query, year_from?, year_to?, limit?}` searches the literature online (`crates/meta/src/literature.rs`): Semantic Scholar, OpenAlex and PubMed always, IEEE Xplore and ScienceDirect with a key; merged by DOI, ranked by how high and in how many sources a paper came up; each hit lists its links (open-access PDFs first: Semantic Scholar, OpenAlex, PubMed Central, arXiv; then publisher pages) and the library's `paper_id` when the DOI is already there. Keys come from the `.env` next to the database: `PUBMED_API_KEY`, `SEMANTIC_SCHOLAR_API_KEY`, `IEEE_API_KEY`, `ELSEVIER_API_KEY` (Scopus is not used: the key is not entitled). Errors never carry the request URL (IEEE and PubMed keys travel in the query string).

`read_web_page {from?, to?}` reads the page in front of the built-in browser (kept in `<data>/web-cache/`: an inline PDF by its pages, other pages as ~4000-character chunks); `AgentContext.web_page {url, title}` and `view: "web"` say when one is in front.

`search_library`, `semantic_search` (by meaning over the semantic vectors, DESIGN §8.2; returns the best-matching page; empty without vectors), `list_papers`, `get_paper`, `read_pages`, `view_pages` (`paper_id`, `pages` ≤4, optional `sha`: page pictures, PNG long side 1600 px, for figures and tables; see DESIGN §10.2), `find_in_paper`, `open_paper`. `paper_id` is the work id used everywhere in the UI (`WorkSummary.id`). Pages are 1-based PDF page numbers. Page text comes from `<data>/parsed/<sha256>/pages.jsonl` (lines of `[page, text]`), extracted on demand when missing.

## Answer format

Citations are `[[paper:ID]]` or `[[paper:ID#pN]]`; the UI renders them as chips that open the paper at that page.

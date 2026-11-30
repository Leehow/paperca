// The browser build (`vite build --mode remote`, docs/remote.md): the page is served by the
// relay after pairing, and every backend call goes over the relay's same-origin `/ws` to the
// Paperca app on the Mac (src-tauri/src/remote.rs). Frames:
//   → {protocolVersion:2, type:"request", id, cmd, args}
//   ← {protocolVersion:2, type:"response", id, ok, result | error}
//   ← {protocolVersion:2, type:"event", event, payload} | {…, call: <request id>, payload}
//   ↔ {v:2, type:"ping" | "pong" | "error" | "replaced" | …} (the relay's own)

export const isRemote = import.meta.env.MODE === "remote";

export type Link = "connecting" | "open" | "host_offline" | "unpaired" | "replaced" | "closed";

type Pending = { resolve: (v: unknown) => void; reject: (e: unknown) => void; onEvent?: (m: unknown) => void };

const PING_MS = 25_000;
/** A request that gets no answer in this long fails (an agent turn streams events, which
 *  keep it alive). */
const IDLE_TIMEOUT_MS = 120_000;

let socket: WebSocket | null = null;
let link: Link = "connecting";
let seq = 0;
let attempt = 0;
const pending = new Map<string, Pending & { timer: ReturnType<typeof setTimeout> }>();
const queue: string[] = [];
const listeners = new Map<string, Set<(p: unknown) => void>>();
const linkWatchers = new Set<(l: Link) => void>();

function setLink(l: Link) {
  if (link === l) return;
  link = l;
  for (const w of linkWatchers) w(l);
}

/** The connection state, for the banner; returns an unsubscribe function. */
export function watchLink(f: (l: Link) => void): () => void {
  linkWatchers.add(f);
  f(link);
  return () => linkWatchers.delete(f);
}

function arm(id: string) {
  const p = pending.get(id);
  if (!p) return;
  clearTimeout(p.timer);
  p.timer = setTimeout(() => fail(id, "Mac 上的 Paperca 很久没有回应"), IDLE_TIMEOUT_MS);
}

function fail(id: string, why: string) {
  const p = pending.get(id);
  if (!p) return;
  clearTimeout(p.timer);
  pending.delete(id);
  p.reject(why);
}

function onFrame(raw: string) {
  let f: Record<string, unknown>;
  try {
    f = JSON.parse(raw);
  } catch {
    return;
  }
  if (f.v === 2) {
    if (f.type === "error" && f.reason === "host_offline") {
      setLink("host_offline");
      for (const id of [...pending.keys()]) fail(id, "Mac 上的 Paperca 不在线");
    } else if (f.type === "replaced") setLink("replaced");
    return;
  }
  if (f.protocolVersion !== 2) return;
  if (link === "host_offline") setLink("open");
  if (f.type === "response" && typeof f.id === "string") {
    const p = pending.get(f.id);
    if (!p) return;
    clearTimeout(p.timer);
    pending.delete(f.id);
    if (f.ok) p.resolve(f.result);
    else p.reject(typeof f.error === "string" ? f.error : "请求失败");
  } else if (f.type === "event") {
    if (typeof f.call === "string") {
      arm(f.call);
      pending.get(f.call)?.onEvent?.(f.payload);
    } else if (typeof f.event === "string") {
      for (const h of listeners.get(f.event) ?? []) h(f.payload);
    }
  }
}

function connect() {
  setLink("connecting");
  const ws = new WebSocket(`${location.protocol === "https:" ? "wss:" : "ws:"}//${location.host}/ws`);
  socket = ws;
  let ping: ReturnType<typeof setInterval> | null = null;
  ws.onopen = () => {
    attempt = 0;
    setLink("open");
    for (const m of queue.splice(0)) ws.send(m);
    ping = setInterval(() => ws.readyState === WebSocket.OPEN && ws.send(JSON.stringify({ v: 2, type: "ping" })), PING_MS);
    // Whatever was on screen may be stale after a gap.
    for (const h of listeners.get("library-changed") ?? []) h(null);
  };
  ws.onmessage = (e) => typeof e.data === "string" && onFrame(e.data);
  ws.onclose = (e) => {
    if (ping) clearInterval(ping);
    if (socket !== ws) return;
    socket = null;
    for (const id of [...pending.keys()]) fail(id, "和 Mac 的连接断了");
    // 4001: the relay wants the pair link again (cookie gone or the link was reset).
    if (e.code === 4001 && link !== "replaced") return setLink("unpaired");
    if (link === "replaced") return;
    setLink("closed");
    const delay = Math.min(30_000, 1000 * 2 ** Math.min(attempt++, 5)) * (0.75 + Math.random() / 2);
    setTimeout(connect, delay);
  };
}

function send(frame: string) {
  if (!socket && link !== "unpaired" && link !== "replaced") connect();
  if (socket?.readyState === WebSocket.OPEN) socket.send(frame);
  else queue.push(frame);
}

/** One backend command on the Mac; `onEvent` gets the messages of its channel, if any. */
export function remoteCall<T>(cmd: string, args: Record<string, unknown> = {}, onEvent?: (m: never) => void): Promise<T> {
  if (link === "unpaired") return Promise.reject("需要重新打开配对链接");
  const id = `${Date.now().toString(36)}-${++seq}-${Math.random().toString(36).slice(2, 8)}`;
  return new Promise<T>((resolve, reject) => {
    pending.set(id, { resolve: resolve as (v: unknown) => void, reject, onEvent: onEvent as ((m: unknown) => void) | undefined, timer: setTimeout(() => {}, 0) });
    arm(id);
    send(JSON.stringify({ protocolVersion: 2, type: "request", id, cmd, args }));
  });
}

export function remoteListen(event: string, handler: (p: unknown) => void): () => void {
  if (!socket && link === "connecting") connect();
  let set = listeners.get(event);
  if (!set) listeners.set(event, (set = new Set()));
  set.add(handler);
  return () => set.delete(handler);
}

/** A library PDF's bytes, read on the Mac in pieces (the relay carries JSON text frames). */
export async function remotePaperBytes(sha256: string, onProgress?: (done: number, size: number) => void): Promise<ArrayBuffer> {
  const CHUNK = 3 * 1024 * 1024;
  const PARALLEL = 3;
  type Piece = { size: number; data: string };
  const decode = (b64: string) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
  const first = await remoteCall<Piece>("paper_chunk", { sha256, offset: 0, len: CHUNK });
  const size = first.size;
  const out = new Uint8Array(size);
  const head = decode(first.data);
  out.set(head, 0);
  let done = head.length;
  onProgress?.(done, size);
  const offsets: number[] = [];
  for (let o = head.length; o < size; o += CHUNK) offsets.push(o);
  const worker = async () => {
    for (let o = offsets.shift(); o !== undefined; o = offsets.shift()) {
      const piece = await remoteCall<Piece>("paper_chunk", { sha256, offset: o, len: CHUNK });
      const bytes = decode(piece.data);
      out.set(bytes, o);
      done += bytes.length;
      onProgress?.(done, size);
    }
  };
  await Promise.all(Array.from({ length: PARALLEL }, worker));
  return out.buffer;
}

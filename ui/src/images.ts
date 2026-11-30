// Pictures for the assistant: pasted or dropped, shrunk to a size a model reads well and the
// remote relay (8 MiB per request, base64 inflates by a third) carries easily.

/** Pictures per message (the backend refuses more). */
export const MAX_PICS = 6;
/** The longer side, in pixels; models downscale larger pictures anyway. */
const MAX_SIDE = 1600;
/** One picture after shrinking. */
const MAX_BYTES = 1_500_000;
/** All pictures of a message together: ~5.4 MB as base64, under the relay's 8 MiB. */
export const MAX_TOTAL_BYTES = 4_000_000;

export type Pic = { id: string; /** `data:` URL for the thumbnail */ url: string; /** base64 of the bytes */ data: string; bytes: number };

const OK_TYPES = ["image/png", "image/jpeg", "image/webp"];

const readDataUrl = (b: Blob) =>
  new Promise<string>((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result));
    r.onerror = () => reject(new Error("读不了这张图片"));
    r.readAsDataURL(b);
  });

const toBlob = (c: HTMLCanvasElement, quality: number) =>
  new Promise<Blob>((resolve, reject) => c.toBlob((b) => (b ? resolve(b) : reject(new Error("压缩图片失败"))), "image/jpeg", quality));

let seq = 0;

/** A picture ready to send: kept as is when it is already small, else drawn smaller as JPEG. */
export async function preparePic(file: Blob): Promise<Pic> {
  const bmp = await createImageBitmap(file).catch(() => {
    throw new Error("这不是能读的图片");
  });
  try {
    let blob: Blob = file;
    const side = Math.max(bmp.width, bmp.height);
    if (!OK_TYPES.includes(file.type) || side > MAX_SIDE || file.size > MAX_BYTES) {
      let scale = Math.min(1, MAX_SIDE / side);
      let quality = 0.85;
      for (let i = 0; i < 6; i++) {
        const c = document.createElement("canvas");
        c.width = Math.max(1, Math.round(bmp.width * scale));
        c.height = Math.max(1, Math.round(bmp.height * scale));
        const g = c.getContext("2d");
        if (!g) throw new Error("压缩图片失败");
        g.fillStyle = "#fff"; // JPEG has no transparency
        g.fillRect(0, 0, c.width, c.height);
        g.drawImage(bmp, 0, 0, c.width, c.height);
        blob = await toBlob(c, quality);
        if (blob.size <= MAX_BYTES) break;
        scale *= 0.8;
        quality = Math.max(0.6, quality - 0.08);
      }
      if (blob.size > MAX_BYTES) throw new Error("这张图片太大，压不小");
    }
    const url = await readDataUrl(blob);
    return { id: `p${Date.now().toString(36)}${++seq}`, url, data: url.slice(url.indexOf(",") + 1), bytes: blob.size };
  } finally {
    bmp.close();
  }
}

/** The pictures in a paste or drop (files that are images; other content is left alone). */
export const imageFiles = (items: DataTransferItemList | FileList | null | undefined): File[] => {
  const out: File[] = [];
  for (const it of Array.from((items ?? []) as ArrayLike<File | DataTransferItem>)) {
    const f = it instanceof File ? it : it.kind === "file" ? it.getAsFile() : null;
    if (f && f.type.startsWith("image/")) out.push(f);
  }
  return out;
};

/** Whether a drop at `position` (Tauri's physical pixels) landed in the open assistant box. */
export function droppedInAssistant(position: { x: number; y: number } | undefined): boolean {
  const el = document.querySelector<HTMLElement>("aside.agent");
  if (!el || el.hidden || !position) return false;
  const r = el.getBoundingClientRect();
  const [x, y] = [position.x / devicePixelRatio, position.y / devicePixelRatio];
  return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
}

/** True when a drag carries files (so the box can show it takes them). */
export const dragHasFiles = (e: { dataTransfer: DataTransfer | null }) => Array.from(e.dataTransfer?.types ?? []).includes("Files");

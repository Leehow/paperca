// Window state kept across launches (open tabs, pane widths, the chosen assistant): one JSON
// object in the database (`ui_state_get` / `ui_state_set`), loaded once before the first
// render and written back shortly after each change. Not localStorage: WebKit drops its most
// recent writes when the app quits.

import { api } from "./api";

let state: Record<string, unknown> = {};
let timer: ReturnType<typeof setTimeout> | null = null;

export async function loadUiState() {
  try {
    state = (await api.uiStateGet()) ?? {};
  } catch {
    state = {};
  }
}

export const uiGet = <T>(key: string): T | undefined => state[key] as T | undefined;

export function uiSet(key: string, value: unknown) {
  state = { ...state, [key]: value };
  if (timer) clearTimeout(timer);
  timer = setTimeout(() => {
    timer = null;
    void api.uiStateSet(state).catch(() => {});
  }, 400);
}

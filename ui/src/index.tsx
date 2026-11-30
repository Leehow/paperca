import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";
import { loadUiState } from "./uistate";
import { restoreTabs } from "./works";

// Tabs, pane widths and the like come back before the first render.
void loadUiState().then(() => {
  restoreTabs();
  createRoot(document.getElementById("root")!).render(<App />);
});

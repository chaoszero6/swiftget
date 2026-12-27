import { applyLanguage, readLanguage } from "../../ui/i18n";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { createRoot } from "react-dom/client";
import App from "./App";
import DownloadWindow from "./DownloadWindow";
import "./style.css";
import "./window.css";

// The browser's own menu and keys (reload, print, save, find) have no place in an app.
window.addEventListener("contextmenu", (e) => e.preventDefault(), true);
window.addEventListener("dragstart", (e) => e.preventDefault(), true);
window.addEventListener("wheel", (e) => { if (e.ctrlKey) e.preventDefault(); }, { passive: false, capture: true });
window.addEventListener("keydown", (e) => {
  const key = e.key.toLowerCase();
  const field = e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement;
  if (key === "a" && (e.ctrlKey || e.metaKey) && !field) e.preventDefault();
  if (key === "f5" || key === "f3" || key === "f7" || ((e.ctrlKey || e.metaKey) && !e.altKey && "rpsfgujo".includes(key))) e.preventDefault();
}, true);
applyLanguage(readLanguage());
const download = getCurrentWindow().label.match(/^download-(\d+)$/);
createRoot(document.getElementById("root")!).render(download ? <DownloadWindow id={Number(download[1])} /> : <App />);

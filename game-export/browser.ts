import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { ExportView } from "./view.js";
import "./style.css";
const bridge = new CadreBridge({ label: "Game Export", callTimeoutMs: 130_000 });
let view: ExportView | undefined, disposed = false;
window.addEventListener("pagehide", () => { disposed = true; view?.dispose(); }, { once: true });
void bridge.connect().then(() => {
  if (disposed) return;
  followHostTheme(bridge);
  view = new ExportView(document.body, bridge);
}).catch(() => { if (!disposed) document.body.textContent = "Game Export could not connect. Reopen this tab."; });

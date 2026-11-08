import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { IdeasView } from "./view.js";
import "./style.css";
const bridge = new CadreBridge({ label: "Game Ideas", callTimeoutMs: 130_000 });
const view = new IdeasView(document.body, bridge);
void view.start().catch(() => { document.body.textContent = "Game Ideas could not connect. Reopen this tab to retry."; });
void bridge.connect().then(() => followHostTheme(bridge));
window.addEventListener("pagehide", () => { view.dispose(); bridge.dispose(); }, { once: true });

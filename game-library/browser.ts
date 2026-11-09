import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { LibraryView } from "./view.js";
import "./style.css";
const bridge = new CadreBridge({ label: "Game Library", callTimeoutMs: 130_000 });
const view = new LibraryView(document.body, bridge);
void view.start().catch(() => { document.body.textContent = "Game Library could not connect. Reopen this tab to retry."; });
void bridge.connect().then(() => followHostTheme(bridge));
window.addEventListener("pagehide", () => { view.dispose(); bridge.dispose(); }, { once: true });

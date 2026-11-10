import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { BuildView } from "./view.js";
import "./style.css";
const bridge = new CadreBridge({ label: "Game Build" }), view = new BuildView(document.body, bridge);
void view.start().catch(() => { document.body.textContent = "Game Build could not connect. Reopen this tab to retry."; });
void bridge.connect().then(() => followHostTheme(bridge));
window.addEventListener("pagehide", () => { view.dispose(); bridge.dispose(); }, { once: true });

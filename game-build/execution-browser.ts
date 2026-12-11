import { KaxBridge, followHostTheme } from "@kax/plugin-frame-runtime";
import { ExecutionView } from "./execution-view.js";
import "./style.css";
const bridge = new KaxBridge({ label: "Run Game Build" });
const view = new ExecutionView(document.body, bridge);
void view.start();
void bridge.connect().then(() => followHostTheme(bridge));
window.addEventListener("pagehide", () => { view.dispose(); bridge.dispose(); }, { once: true });

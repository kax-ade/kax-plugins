import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { SyncView } from "./view.js";
import "./browser.css";

const view = new SyncView(document.body, new CadreBridge({ label: "Gear Zero Sync", callTimeoutMs: 40_000 }));
void view.start();
window.addEventListener("pagehide", () => view.dispose(), { once: true });

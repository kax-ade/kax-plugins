import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { SyncView } from "../gear-zero-shared/view.js";
import "../gear-zero-shared/style.css";
const view = new SyncView(document.body, new CadreBridge({ label: "Gear Zero Assistant", callTimeoutMs: 40_000 }), true);
void view.start();
window.addEventListener("pagehide", () => view.dispose(), { once: true });

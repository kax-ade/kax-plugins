import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { SyncView } from "../gear-zero-shared/view.js";
import "../gear-zero-shared/style.css";
const view = new SyncView(document.body, new CadreBridge({ label: "Gear Zero Sync", callTimeoutMs: 40_000 }));
void view.start();
window.addEventListener("pagehide", () => view.dispose(), { once: true });

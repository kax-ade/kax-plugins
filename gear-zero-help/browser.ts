import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { HelpView } from "./help-view.js";
import "../gear-zero-shared/style.css";
const view = new HelpView(document.body, new CadreBridge({ label: "Gear Zero Assistant", callTimeoutMs: 40_000 }));
void view.start();
window.addEventListener("pagehide", () => view.dispose(), { once: true });

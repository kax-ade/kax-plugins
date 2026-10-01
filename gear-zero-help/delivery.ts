import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { SyncView } from "../gear-zero-shared/view.js";
import "../gear-zero-shared/style.css";
const bridge = new CadreBridge({ label: "Gear Zero Assistant", callTimeoutMs: 40_000 });
const view = new SyncView(document.body, bridge, true);
void view.start();
// The stylesheet has no palette of its own: paint with the host's tokens, and follow its theme.
void bridge.connect().then(() => followHostTheme(bridge));
window.addEventListener("pagehide", () => view.dispose(), { once: true });

import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { ArcadeView } from "./arcade-view.js";
import "../gear-zero-shared/style.css";
import "./arcade-style.css";
const bridge = new CadreBridge({ label: "Gear Zero Arcade", callTimeoutMs: 40_000 });
const view = new ArcadeView(document.body, bridge);
void view.start();
void bridge.connect().then(() => followHostTheme(bridge), () => {});
window.addEventListener("pagehide", () => view.dispose(), { once: true });

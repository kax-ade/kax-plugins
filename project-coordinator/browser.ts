import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { CoordinatorView } from "./view.js";
import "./style.css";
const bridge = new CadreBridge({ label: "Project Coordinator" });
let followsTheme = false;
const view = new CoordinatorView(document.body, {
  connect: async () => { await bridge.connect(); if (!followsTheme) { followHostTheme(bridge); followsTheme = true; } },
  call: (method, params, options) => bridge.call(method, params, options),
});
void view.start();
window.addEventListener("pagehide", () => { view.dispose(); bridge.dispose(); }, { once: true });

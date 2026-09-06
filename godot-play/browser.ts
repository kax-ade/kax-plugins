import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { GodotPlayView } from "./view.js";
import "./browser.css";

const view = new GodotPlayView(document.body, new CadreBridge({ label: "Godot Play", callTimeoutMs: 20_000 }));
void view.start().finally(() => {
  // Register after the shared bridge's terminal marker, so host teardown sees that marker first.
  window.addEventListener("pagehide", () => view.dispose(), { once: true });
});

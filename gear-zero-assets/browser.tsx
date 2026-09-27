import * as React from "react";
import { createRoot } from "react-dom/client";
import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { App } from "./App.js";
import "./style.css";
const bridge = new CadreBridge({ label: "Gear Zero Assets", callTimeoutMs: 330_000 });
void bridge.connect().then(() => {
  const root = createRoot(document.getElementById("root")!);
  root.render(<App bridge={bridge} />);
  window.addEventListener("pagehide", () => { root.unmount(); bridge.dispose(); }, { once: true });
});

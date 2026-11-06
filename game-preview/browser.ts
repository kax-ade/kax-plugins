import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { GamePreviewView } from "./view.js";
import "./style.css";
import "./phone.css";
import "./evidence.css";
const view = new GamePreviewView(document.body, new CadreBridge({label: "Game Preview", callTimeoutMs: 600_000}));
void view.start().finally(() => window.addEventListener("pagehide", () => view.dispose(), {once: true}));

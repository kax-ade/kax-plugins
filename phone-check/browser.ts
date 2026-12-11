import { KaxBridge, followHostTheme } from "@kax/plugin-frame-runtime";
import { PhoneCheckView } from "./view.js";
import "./style.css";
const bridge = new KaxBridge({ label: "Phone Check", callTimeoutMs: 30000 });
const view = new PhoneCheckView(document.body, bridge);
void view.start();
window.addEventListener("pagehide", () => view.dispose(), { once: true });
void bridge
  .connect()
  .then(() => followHostTheme(bridge))
  .catch(() => {});

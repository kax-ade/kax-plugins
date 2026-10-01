import { CadreBridge } from "@cadre/plugin-frame-runtime";
import { GitPanelView } from "./view.js";
import "./browser.css";

/**
 * The section's entry point.
 *
 * The host binds a `panelSection` to its session on `init`, so this waits for `connect()` — which
 * resolves once that has arrived — and only then reads. Constructing the view before the bind would
 * draw the "no session" state for a frame that is about to have one, and `refresh()` would then
 * need a re-entrant path this panel deliberately does not have.
 */
const bridge = new CadreBridge({ label: "Git", callTimeoutMs: 20_000 });
void bridge.connect().then(() => {
  const view = new GitPanelView(document.body, bridge, bridge.sessionId);
  window.addEventListener("pagehide", () => view.dispose(), { once: true });
  return view.refresh();
});

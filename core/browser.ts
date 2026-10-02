import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { CoreView } from "./view.js";
import "./browser.css";

/**
 * The section's entry point.
 *
 * The host binds a `panelSection` to its session on `init`, so this waits for `connect()` — which
 * resolves once that has arrived — and only then reads. Constructing the view before the bind would
 * draw the "not bound" state for a frame that is about to be bound, and `refresh()` would then need
 * a re-entrant path this panel deliberately does not have.
 *
 * The theme is followed rather than copied: `followHostTheme` writes the host's own token values
 * onto this document as custom properties, so the section is repainted by the theme engine instead
 * of carrying a snapshot of a palette that was current when the frame opened.
 */
const bridge = new CadreBridge({ label: "Core", callTimeoutMs: 20_000 });
void bridge.connect().then(() => {
  followHostTheme(bridge);
  const view = new CoreView(document.body, bridge, bridge.sessionId, bridge.locale);
  window.addEventListener("pagehide", () => view.dispose(), { once: true });
  return view.refresh();
});

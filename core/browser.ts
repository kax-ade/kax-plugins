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
 *
 * **Both failures are terminal and both are drawn.** `connect()` rejects when the handshake never
 * arrives — a frame whose host went away before it could bind — and `refresh()` can reject with a
 * programming error this panel did not anticipate. Either would otherwise be an unhandled rejection
 * in a document nobody can see a console for, so both end in the same place: the section's own
 * failure line, which is the one thing a reader can act on.
 */
const bridge = new CadreBridge({ label: "Core", callTimeoutMs: 20_000 });
let view: CoreView | undefined;
window.addEventListener("pagehide", () => view?.dispose(), { once: true });

void bridge
  .connect()
  .then(() => {
    followHostTheme(bridge);
    view = new CoreView(document.body, bridge, bridge.sessionId, bridge.locale);
    return view.refresh();
  })
  .catch(() => {
    // A frame that never bound, or a read that threw where this panel promised it would not. The
    // host draws its own placeholder for the states it can name; what this adds is a body that says
    // something rather than a blank box for the states it cannot.
    if (view !== undefined) view.showFailure();
    else document.body.textContent = "This section could not start.";
  });

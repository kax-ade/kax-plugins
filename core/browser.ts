import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { CoreView } from "./view.js";
import { REFRESH_ACTION } from "./native.js";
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
 * # Teardown is recorded before there is anything to tear down
 *
 * A frame can be hidden before its handshake lands — the reader closes the card while the port is
 * still coming — and `pagehide` fires for the document either way. A handler that only disposed
 * `view` would do nothing at that moment and then be removed, so the `connect()` continuation would
 * go on to install theme handling, build the view and start two reads **for a frame that is already
 * gone**. The `torn` flag is checked on both paths instead, because the window between `connect()`
 * resolving and the view existing is exactly the one this is for.
 *
 * # Both failures are terminal, and both are drawn
 *
 * `connect()` rejects when the handshake never arrives; `refresh()` can reject with something this
 * panel did not anticipate. Either would otherwise be an unhandled rejection in a document nobody
 * can read a console from, so both end in the section's own failure line — and that line is view
 * *state*, so a later redraw (a locale push) does not wipe it.
 */
const bridge = new CadreBridge({ label: "Core", callTimeoutMs: 20_000 });
let view: CoreView | undefined;
let torn = false;

window.addEventListener(
  "pagehide",
  () => {
    torn = true;
    view?.dispose();
  },
  { once: true },
);

void bridge
  .connect()
  .then(() => {
    // The document is already hidden: nothing will draw, so nothing is read and no listener is
    // installed on a port that is about to close.
    if (torn) return undefined;
    followHostTheme(bridge);
    // Drawn by the host as a native panel document, as Git is; the frame's own drawing is only the
    // fallback for an app that refuses the document. See `native.ts`.
    const mounted = new CoreView(document.body, bridge, bridge.sessionId, bridge.locale, (panel) => bridge.renderPanel(panel));
    view = mounted;
    const unsubscribe = bridge.onPanelAction((id) => {
      if (id === REFRESH_ACTION) void mounted.refresh().catch(() => mounted.showFailure());
    });
    window.addEventListener("pagehide", unsubscribe, { once: true });
    return mounted.refresh();
  })
  .catch(() => {
    // A frame that never bound, or a read that threw where this panel promised it would not. The
    // host draws its own placeholder for the states it can name; what this adds is a body that says
    // something rather than a blank box for the states it cannot.
    if (torn) return;
    if (view !== undefined) view.showFailure();
    else document.body.textContent = "This section could not start.";
  });

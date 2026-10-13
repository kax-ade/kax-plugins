import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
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
  /*
    **The host's theme, adopted.** `followHostTheme` applies the tokens the `init` carried and
    re-applies them on every `cadre-plugin-bridge.tokens`, which is the whole point of the token
    contract: a frame is an opaque origin that cannot read the host document, so a section that
    never calls this draws with its own stylesheet's fallbacks -- the *light* values -- no matter
    which theme the app is in. Every colour rule in `browser.css` is a token reference for exactly
    this reason, and without this line they all resolve to their fallbacks.

    Called after `connect` resolves, per its own contract: before that there are no tokens to read.
  */
  followHostTheme(bridge);
  const view = new GitPanelView(document.body, bridge, bridge.sessionId, (document) => bridge.renderPanel(document));
  const unsubscribe = bridge.onPanelAction((id) => {
    if (id === "refresh") { void view.refresh(); return; }
    const target = view.reviewTarget(id);
    if (target !== undefined) {
      void bridge.call("cadre-plugin-bridge.open", { target }).catch(() => view.actionFailed("Could not open this review. Try again."));
    }
  });
  window.addEventListener("pagehide", () => { unsubscribe(); view.dispose(); }, { once: true });
  return view.refresh();
});

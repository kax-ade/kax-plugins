import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import { UnrealProjectView } from "./view.js";
import "../unreal-shared/frame.css";

/**
 * The section's entry point. The host binds a panel section to its session on `init`, which
 * `connect()` waits for; reading before that would ask about a workspace the frame does not have yet.
 */
const bridge = new CadreBridge({ label: "Unreal Project", callTimeoutMs: 30_000 });
let view: UnrealProjectView | undefined;
let torn = false;
window.addEventListener("pagehide", () => { torn = true; view?.dispose(); }, { once: true });

void bridge.connect().then(() => {
  if (torn) return undefined;
  followHostTheme(bridge);
  view = new UnrealProjectView(document.body, bridge, bridge.locale);
  const offLocale = bridge.onLocale((locale) => view?.setLocale(locale));
  const offAction = bridge.onPanelAction((id) => { if (id === "refresh") void view?.refresh(); });
  window.addEventListener("pagehide", () => { offLocale(); offAction(); }, { once: true });
  return view.refresh();
}).catch(() => {
  if (!torn && view === undefined) document.body.textContent = "This section could not start.";
});

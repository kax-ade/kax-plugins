import { CadreBridge, followHostTheme, installDialogs } from "@cadre/plugin-frame-runtime";
import { DataTableView } from "./view.js";
import "../unreal-shared/frame.css";
import "./table.css";

/** The editor's entry point: bound to its project or session on `init`, which `connect()` waits for. */
const bridge = new CadreBridge({ label: "Unreal DataTable", callTimeoutMs: 30_000 });
const dialogs = installDialogs();
let view: DataTableView | undefined;
window.addEventListener("pagehide", () => { view?.dispose(); }, { once: true });

void bridge.connect().then(() => {
  followHostTheme(bridge);
  view = new DataTableView(document.body, bridge, bridge.locale, (q) => dialogs.confirm(q));
  bridge.onLocale((locale) => view?.setLocale(locale));
  return view.start();
}).catch(() => {
  if (view === undefined) document.body.textContent = "This editor could not start.";
});

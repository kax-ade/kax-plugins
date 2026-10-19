/**
 * The Perforce section's frame: a hidden controller that reads its own service and publishes a
 * native panel document (`./document.ts`) for the host to draw.
 *
 * # Where the data comes from
 *
 * Not `plugin.data.vcs.*`: that family is git's -- the daemon answers it with `git` commands
 * (`crates/cadred/src/git_view.rs`) and there is no Perforce arm behind it. So this frame calls its
 * own `service` through the bridge's service forward, the path Godot Play and UI Studio take.
 *
 * # The answer is wrapped, and that is the difference from `plugin.data.*`
 *
 * A service reply is `{ ok: true, value }` or `{ ok: false, error }` -- built by the daemon in
 * `asset_studio::router::reply` and passed through by the bridge. `plugin.data.*` resolves bare and
 * rejects on refusal. Reading one convention as the other is what made the git panel draw "could not
 * read" for reads that had succeeded (`#1116`), so {@link call} is the only place either is decoded.
 *
 * # A row click binds; it never edits
 *
 * Binding is a store-only change, reversible by binding again. Opening, reverting and creating are
 * agent tools, where the daemon raises an approval a person answers -- a click in a summary section
 * is not consent to change a depot.
 */

import { CadreBridge, followHostTheme } from "@cadre/plugin-frame-runtime";
import type { PerforceChange, PerforceChangeRow, PerforceStatus, ServiceEnvelope } from "./contract.js";
import { perforceDocument, type PerforceAnswers } from "./document.js";
import "./browser.css";

/** Longer than one `p4`, because a workspace's first status also runs `client -o` and `login -s`. */
const CALL_TIMEOUT_MS = 20_000;
/** How many of the client's other changelists the section offers to bind to. */
const OTHER_CHANGES = 12;

const bridge = new CadreBridge({ label: "Perforce", callTimeoutMs: CALL_TIMEOUT_MS });

/** One service method, unwrapped. Rejects on a daemon refusal and on a service error alike. */
async function call<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
  const envelope = await bridge.call(method, params) as ServiceEnvelope<T> | null;
  if (envelope === null || typeof envelope !== "object" || !("ok" in envelope)) {
    throw new Error("The Perforce service answered with something unexpected.");
  }
  if (!envelope.ok) throw new Error(envelope.error?.message ?? "Perforce refused that.");
  return envelope.value;
}

void bridge.connect().then(async () => {
  followHostTheme(bridge);

  let answers: PerforceAnswers = {};
  let actionError: string | undefined;
  let changeFailed = false;
  const publish = (loading = false) =>
    bridge.renderPanel(perforceDocument(answers, { loading, actionError, changeFailed })).catch(() => undefined);

  const refresh = async () => {
    let status: PerforceStatus | undefined;
    try {
      status = await call<PerforceStatus>("status");
    } catch {
      // A refusal, a timeout or a dead service: drawn as the failure state, not as "not Perforce".
      answers = {};
      await publish();
      return;
    }
    // The changelist and the others are read side by side, and each failure costs only its own
    // section: a client whose `changes` is refused still shows what this chat has open. The bound
    // changelist is asked for **by number**, the one `status` just reported, so a rebind between the
    // two reads cannot put one changelist's files under another's badge.
    const bound = status.connected ? status.boundChange : undefined;
    let failed = false;
    const [change, others] = status.connected
      ? await Promise.all([
        bound === undefined ? undefined : call<PerforceChange>("changelist", { change: bound.change }).catch(() => { failed = true; return undefined; }),
        call<{ changelists: PerforceChangeRow[] }>("changelists", { limit: OTHER_CHANGES }).then((answer) => answer.changelists).catch(() => []),
      ])
      : [undefined, []];
    answers = { status, change, otherChanges: others };
    changeFailed = failed;
    await publish();
  };

  const unsubscribe = bridge.onPanelAction((id) => {
    if (id === "refresh") { actionError = undefined; void refresh(); return; }
    const match = /^bind:(\d+|default)$/.exec(id);
    if (match === null) return;
    void call("bind", { change: match[1] })
      .then(() => { actionError = undefined; return refresh(); })
      .catch(async (failure: unknown) => {
        actionError = failure instanceof Error ? failure.message : String(failure);
        await publish();
      });
  });

  window.addEventListener("pagehide", () => { unsubscribe(); bridge.dispose(); }, { once: true });
  await publish(true);
  await refresh();
});

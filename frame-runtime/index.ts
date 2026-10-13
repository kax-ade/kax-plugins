/**
 * The frame half of CADRE's plugin bridge, shared by every bundled plugin frame.
 *
 * A plugin frame is a `sandbox="allow-scripts"` iframe with an opaque origin: it can fetch nothing,
 * reach no Tauri global and read none of the host page. Its one way out is the `MessagePort` the
 * host transfers in its `cadre-plugin-bridge.init` message (`packages/client/src/workbench/
 * pluginBridge.ts` is the other end and the policy). This module is the frame's side of that
 * handshake, plus the one thing a frame cannot do for itself once sandboxed: ask a question with
 * `prompt`/`confirm`, which neither the sandbox nor wry's WebKit view will show.
 *
 * Kept out of the client package on purpose: a plugin's browser entry is bundled into its own
 * single-file document, and importing this from `@cadre/client` would pull the client's module
 * graph in with it.
 */

import { pluginLevelOf, type PluginScopeLevel } from "@cadre/protocol/plugin-anchors";
import type { PluginPanelDocumentMsg } from "@cadre/protocol/plugin-panel";
export type { PluginPanelDocumentMsg, PluginPanelSection, PluginPanelRow } from "@cadre/protocol/plugin-panel";

/** The largest chunk one `cadre-plugin-bridge.blob` frame carries -- `PLUGIN_BRIDGE_MAX_BLOB_CHUNK_BYTES`. */
export const BRIDGE_CHUNK_BYTES = 256 * 1024;

/**
 * Who this frame is, as the host told it: the plugin and contribution, this open instance, and the
 * anchors of the scope chain it is bound to. `machineId` is absent for an `app`-level frame.
 */
export type BridgeIdentity = {
  pluginId: string; contributionId: string; instanceId: string;
  machineId?: string; sessionId?: string; workspacePath?: string; contextId?: string;
};
type Init = BridgeIdentity & { type: "cadre-plugin-bridge.init"; locale?: string; tokens?: PluginFrameTokens };

/**
 * The design tokens the host pushes, as data. `workbench/pluginTokens.ts` in the client reads them
 * off its own document and owns the table of names; this is the frame's view of the same shape.
 *
 * Every field but `mode` is optional and every map is open: a token this build of CADRE does not
 * carry is **absent** rather than empty, so a frame can tell "the host did not send this" from
 * "the host deliberately sent a blank", and keep its own fallback for the difference. Declared
 * here rather than imported from the client, which a frame's single-file document cannot reach.
 */
export interface PluginFrameTokens {
  /** Which mode the values were resolved for, so a frame keys its own two-mode CSS off one field. */
  readonly mode: "light" | "dark";
  /** CSS custom property name (no leading `--`) to its resolved value. See `PLUGIN_FRAME_TOKEN_NAMES`. */
  readonly colors?: Readonly<Record<string, string>>;
  /** `radius`, `radius-sm`, `radius-lg`, `control-h`, `row-py`. */
  readonly shape?: Readonly<Record<string, string>>;
  /** `font-display`, `font-body`, `font-mono`. */
  readonly fonts?: Readonly<Record<string, string>>;
  /** The type scale, by the Tailwind class name a component writes. */
  readonly type?: Readonly<Record<string, { readonly size: string; readonly lineHeight: string }>>;
  /** The `--ring-style` that gates `colors.ring`, which a colour alone cannot express. */
  readonly ringStyle?: string;
}

/** The two pushes the host makes on the port `init` already handed over. Neither is a second `init`. */
type Push = { type: "cadre-plugin-bridge.tokens"; tokens: PluginFrameTokens }
  | { type: "cadre-plugin-bridge.locale.changed"; locale: string };

export type TokensListener = (tokens: PluginFrameTokens) => void;
export type LocaleListener = (locale: string) => void;
type Reply = BridgeIdentity & {
  type: "cadre-plugin-bridge.result" | "cadre-plugin-bridge.error" | "cadre-plugin-bridge.blob.ack";
  nonce: string; result?: unknown; message?: string; blobId?: string; seq?: number;
};
type Pending = { resolve(value: unknown): void; reject(error: Error): void; timer: ReturnType<typeof setTimeout> };

export interface BridgeOptions {
  /** Names the plugin in the two failure messages a caller sees. */
  label: string;
  /**
   * How long one call waits for the host. Slightly above the daemon's own 120 s service timeout by
   * default, so the daemon's specific refusal wins the race against this generic one.
   */
  callTimeoutMs?: number;
}

/** `crypto.randomUUID` exists only in secure contexts, and WebKit does not grant one to an opaque
 *  loopback frame; `getRandomValues` is available everywhere. */
export function randomId(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

/** One contributor's answer to {@link CadreBridge.extensions}. */
export type PluginExtensionOutcome =
  | { pluginId: string; pluginName: string; extensionId: string; status: "ready"; value: unknown }
  | { pluginId: string; pluginName: string; extensionId: string; status: "error" | "unavailable"; message: string };

export class CadreBridge {
  private port?: MessagePort;
  private identityValue?: BridgeIdentity;
  private localeValue?: string;
  private tokensValue?: PluginFrameTokens;
  private connecting?: Promise<void>;
  private cancelHandshake?: () => void;
  private readonly tokensListeners = new Set<TokensListener>();
  private readonly localeListeners = new Set<LocaleListener>();
  private readonly panelActionListeners = new Set<(id: string) => void>();
  private readonly waiting = new Map<string, Pending>();
  private readonly label: string;
  private readonly callTimeoutMs: number;
  private readonly endDocument = () => {
    if (!this.port || !this.identityValue) return;
    // This terminal marker follows all snapshots on the same port, even when the host's event
    // loop is busy reparenting our iframe. It needs no reply from the document being destroyed.
    this.port.postMessage({ ...this.identityValue, type: "cadre-plugin-bridge.call", method: "cadre-plugin-bridge.end",
      nonce: randomId(), ts: Date.now() });
  };

  constructor(options: BridgeOptions) {
    this.label = options.label;
    this.callTimeoutMs = options.callTimeoutMs ?? 130_000;
  }

  /**
   * Wait for the host's init message; only the parent may hand over the port. Safe to call more
   * than once -- a frame's entry and its view may both await it -- and every caller shares the one
   * handshake rather than each installing a listener of its own.
   */
  connect(): Promise<void> {
    this.connecting ??= this.handshake();
    return this.connecting;
  }

  private async handshake(): Promise<void> {
    await new Promise<void>((resolve) => {
      const receive = (event: MessageEvent<unknown>) => {
        if (event.source !== window.parent) return;
        const value = event.data as Partial<Init> | null;
        if (!value || value.type !== "cadre-plugin-bridge.init" || event.ports.length !== 1) return;
        const fields = [value.pluginId, value.contributionId, value.instanceId];
        if (!fields.every((field) => typeof field === "string" && field.length > 0)) return;
        // The one rule for the anchors, shared with the host: a well-formed chain at any level. The
        // connection id is not an anchor, so it is checked here: absent, or a non-empty string.
        if (pluginLevelOf(value) === undefined) return;
        if (value.contextId !== undefined && (typeof value.contextId !== "string" || value.contextId.length === 0)) return;
        window.removeEventListener("message", receive);
        this.cancelHandshake = undefined;
        this.identityValue = identityOf(value as Init);
        this.localeValue = typeof value.locale === "string" ? value.locale : undefined;
        this.tokensValue = isFrameTokens(value.tokens) ? value.tokens : undefined;
        this.port = event.ports[0];
        this.port.onmessage = (reply) => this.receive(reply.data);
        this.port.start();
        window.addEventListener("pagehide", this.endDocument, { once: true });
        resolve();
      };
      window.addEventListener("message", receive);
      // A bridge disposed before the host answered must not be granted a port by a late init.
      this.cancelHandshake = () => window.removeEventListener("message", receive);
    });
  }

  /**
   * The host UI language (BCP 47), as of the latest word from the host: `init`, then every
   * `cadre-plugin-bridge.locale.changed` since. Kept current while the pane stays open, so read it
   * at render time -- or subscribe with {@link onLocale} to re-render when it moves.
   */
  get locale(): string | undefined { return this.localeValue; }

  /**
   * The host's resolved design tokens, as of the latest word from the host: `init`, then every
   * `cadre-plugin-bridge.tokens` since. `undefined` before `connect` resolves and from a host that
   * predates the theme contract, so a frame keeps its own fallback styling for that case.
   */
  get tokens(): PluginFrameTokens | undefined { return this.tokensValue; }

  /**
   * Call `listener` with the new tokens each time the host's theme changes. Not called for the
   * `init` value -- read {@link tokens} for that. Returns the unsubscribe.
   */
  onTokens(listener: TokensListener): () => void {
    this.tokensListeners.add(listener);
    return () => { this.tokensListeners.delete(listener); };
  }

  /**
   * Call `listener` with the new locale each time the host language changes, so a frame re-renders
   * its own strings without being reopened. Not called for the `init` value -- read {@link locale}
   * for that. Returns the unsubscribe.
   */
  onLocale(listener: LocaleListener): () => void {
    this.localeListeners.add(listener);
    return () => { this.localeListeners.delete(listener); };
  }

  get sessionId(): string | undefined { return this.identityValue?.sessionId; }
  /**
   * Where this frame is bound: `app`, `machine`, `project` or `session`. A `project..session`
   * plugin branches on this to offer what only a chat can do (send to the agent), rather than
   * sniffing `sessionId`. `app` before `connect` resolves, as an unbound frame.
   */
  get level(): PluginScopeLevel { return pluginLevelOf(this.identityValue ?? {}) ?? "app"; }
  get viewId(): string { return this.identityValue?.sessionId ?? this.identityValue?.instanceId ?? "cadre-view"; }
  get identity(): BridgeIdentity | undefined { return this.identityValue; }

  private post(message: Record<string, unknown>, transfer: Transferable[] = [], timeoutMs = this.callTimeoutMs): Promise<unknown> {
    if (!this.port || !this.identityValue) return Promise.reject(new Error("CADRE plugin bridge is unavailable."));
    const nonce = randomId();
    const promise = new Promise<unknown>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.waiting.delete(nonce);
        reject(new Error(`${this.label} call timed out.`));
      }, timeoutMs);
      this.waiting.set(nonce, { resolve, reject, timer });
    });
    this.port.postMessage({ nonce, ts: Date.now(), ...this.identityValue, ...message }, transfer);
    return promise;
  }

  call(method: string, params: unknown = {}, options?: { timeoutMs?: number }): Promise<unknown> {
    return this.post({ type: "cadre-plugin-bridge.call", method, params }, [], options?.timeoutMs);
  }

  /** Publish structured content for CADRE to draw with its own panel components. */
  async renderPanel(document: PluginPanelDocumentMsg | null): Promise<void> {
    await this.call("cadre-plugin-bridge.panel.render", document);
  }

  /**
   * Every contribution to one of **this plugin's own** extension points, each settled on its own:
   * `ready` with the contributor's value, `error`, or `unavailable` with the reason (blocked, an
   * incompatible contract, a write handler). The host gathers them from each contributor's service;
   * a frame cannot ask about a point another plugin owns.
   */
  async extensions(point: string, params?: unknown, options?: { timeoutMs?: number }): Promise<PluginExtensionOutcome[]> {
    const answer = await this.call("cadre-plugin-bridge.extensions.query", { point, params: params ?? null }, { timeoutMs: options?.timeoutMs ?? 25_000 }) as { contributions?: unknown } | null;
    return Array.isArray(answer?.contributions) ? answer.contributions as PluginExtensionOutcome[] : [];
  }

  onPanelAction(listener: (id: string) => void): () => void {
    this.panelActionListeners.add(listener);
    return () => { this.panelActionListeners.delete(listener); };
  }

  /** Hand a complete snapshot to an opted-in host method in this event, without chunk round trips. */
  callBinary(method: string, bytes: Uint8Array, params: unknown = {}): Promise<unknown> {
    if (!bytes.byteLength || bytes.byteLength > 32 * 1024 * 1024) {
      return Promise.reject(new Error("Plugin snapshots must contain between 1 byte and 32 MiB."));
    }
    // Own only this view's bytes: transferring a subarray's backing buffer would expose its neighbours.
    const owned = new Uint8Array(bytes).buffer;
    return this.post({ type: "cadre-plugin-bridge.call", method, params, bytes: owned }, [owned]);
  }

  /**
   * Stage `bytes` in the host over the bridge, {@link BRIDGE_CHUNK_BYTES} at a time, and return the
   * id a later call names them by. The host holds a staged blob for one call only.
   */
  async stageBlob(bytes: Uint8Array): Promise<string> {
    const blobId = randomId();
    for (let offset = 0, seq = 0; offset < bytes.byteLength; offset += BRIDGE_CHUNK_BYTES, seq += 1) {
      const chunk = bytes.slice(offset, Math.min(offset + BRIDGE_CHUNK_BYTES, bytes.byteLength));
      await this.post({
        type: "cadre-plugin-bridge.blob", blobId, seq,
        final: offset + chunk.byteLength === bytes.byteLength, chunk: chunk.buffer,
      }, [chunk.buffer]);
    }
    return blobId;
  }

  dispose(): void {
    this.panelActionListeners.clear();
    this.cancelHandshake?.();
    this.cancelHandshake = undefined;
    window.removeEventListener("pagehide", this.endDocument);
    this.port?.close();
    this.port = undefined;
    for (const pending of this.waiting.values()) {
      clearTimeout(pending.timer);
      pending.reject(new Error(`${this.label} closed.`));
    }
    this.waiting.clear();
    this.tokensListeners.clear();
    this.localeListeners.clear();
  }

  private receive(raw: unknown): void {
    if (this.receivePush(raw)) return;
    const reply = raw as Partial<Reply> | null;
    if (!reply || typeof reply.nonce !== "string") return;
    const pending = this.waiting.get(reply.nonce);
    if (!pending) return;
    this.waiting.delete(reply.nonce);
    clearTimeout(pending.timer);
    if (reply.type === "cadre-plugin-bridge.error") pending.reject(new Error(reply.message ?? "Plugin call failed."));
    else pending.resolve(reply.result ?? reply);
  }

  /**
   * A host push, which carries no nonce because nothing asked for it. `true` when `raw` was one --
   * including a malformed one, which is dropped rather than read as a reply. The stored value moves
   * before any listener runs, so a listener that reads the getter sees the value it was handed.
   */
  private receivePush(raw: unknown): boolean {
    if ((raw as { type?: unknown } | null)?.type === "cadre-plugin-bridge.panel.action") {
      const id = (raw as { id?: unknown }).id;
      if (typeof id === "string") for (const listener of [...this.panelActionListeners]) notify(listener, id);
      return true;
    }
    const push = raw as Partial<Push> | null;
    if (push?.type === "cadre-plugin-bridge.tokens") {
      const tokens = (push as { tokens?: unknown }).tokens;
      if (!isFrameTokens(tokens)) return true;
      this.tokensValue = tokens;
      for (const listener of [...this.tokensListeners]) notify(listener, tokens);
      return true;
    }
    if (push?.type === "cadre-plugin-bridge.locale.changed") {
      const locale = (push as { locale?: unknown }).locale;
      if (typeof locale !== "string" || locale.length === 0) return true;
      this.localeValue = locale;
      for (const listener of [...this.localeListeners]) notify(listener, locale);
      return true;
    }
    return false;
  }
}

/**
 * The seven fields that say who this frame is, and nothing else from the init. `post` spreads the
 * identity into every call envelope, so an allowlist keeps the palette -- and whatever field the
 * host adds to `init` next -- from riding along on each call.
 */
function identityOf(init: Init): BridgeIdentity {
  const identity: BridgeIdentity = { pluginId: init.pluginId, contributionId: init.contributionId, instanceId: init.instanceId };
  for (const key of ["machineId", "sessionId", "workspacePath", "contextId"] as const) {
    if (init[key] !== undefined) identity[key] = init[key];
  }
  return identity;
}

/** One listener's throw must not stop the rest, nor unwind into the port's message handler. */
function notify<T>(listener: (value: T) => void, value: T): void {
  try { listener(value); } catch (error) { console.error(error); }
}

/** The one shape check a frame makes of host data: an object whose `mode` is one of the two. */
function isFrameTokens(value: unknown): value is PluginFrameTokens {
  if (!value || typeof value !== "object") return false;
  const mode = (value as { mode?: unknown }).mode;
  return mode === "light" || mode === "dark";
}

/** A plain object to read names off: never a string, whose indices would read as token names. */
function isMap<T>(value: Readonly<Record<string, T>> | undefined): value is Readonly<Record<string, T>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** A custom property name the host may name: lower-case words joined by hyphens, as in `styles.css`. */
const TOKEN_NAME = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

/**
 * Write `tokens` onto `root` (the frame's own `<html>` by default) as the host's CSS custom
 * properties, so a stylesheet that says `var(--background)` paints with the host's real palette.
 *
 * Only a name the host could send is written, and `setProperty` parses each value as that one
 * property, so a value cannot close the declaration and start another. A token absent from
 * `tokens` has its inline value **removed**, so the stylesheet's own fallback shows through
 * rather than a stale value from the previous theme. `mode` becomes the `dark` class and
 * `color-scheme`, which is how the host itself keys its two modes (`theme/apply.ts`).
 */
export function applyFrameTokens(tokens: PluginFrameTokens, root: HTMLElement = document.documentElement): void {
  const next = new Map<string, string>();
  const take = (map: Readonly<Record<string, string>> | undefined) => {
    if (!isMap(map)) return;
    for (const [name, value] of Object.entries(map)) {
      if (TOKEN_NAME.test(name) && typeof value === "string" && value.length > 0) next.set(`--${name}`, value);
    }
  };
  take(tokens.colors);
  take(tokens.shape);
  take(tokens.fonts);
  for (const [name, step] of Object.entries(isMap(tokens.type) ? tokens.type : {})) {
    if (!TOKEN_NAME.test(name) || !step || typeof step !== "object") continue;
    if (typeof step.size === "string" && step.size) next.set(`--text-${name}`, step.size);
    if (typeof step.lineHeight === "string" && step.lineHeight) next.set(`--text-${name}--line-height`, step.lineHeight);
  }
  if (typeof tokens.ringStyle === "string" && tokens.ringStyle) next.set("--ring-style", tokens.ringStyle);

  const style = root.style;
  const written = appliedTokens.get(root) ?? new Set<string>();
  for (const name of written) if (!next.has(name)) style.removeProperty(name);
  for (const [name, value] of next) style.setProperty(name, value);
  appliedTokens.set(root, new Set(next.keys()));
  root.classList.toggle("dark", tokens.mode === "dark");
  style.setProperty("color-scheme", tokens.mode);
}

/** What {@link applyFrameTokens} last wrote per root, so the next theme can take back what it drops. */
const appliedTokens = new WeakMap<HTMLElement, Set<string>>();

/**
 * Keep `root` painted with the host's theme for the life of `bridge`: apply the tokens it has now,
 * then again on every `cadre-plugin-bridge.tokens`. Call after `connect` resolves. Returns the
 * unsubscribe. A host that sends no tokens leaves `root` untouched, so the frame's own stylesheet
 * fallbacks remain in charge.
 */
export function followHostTheme(bridge: CadreBridge, root: HTMLElement = document.documentElement): () => void {
  if (bridge.tokens) applyFrameTokens(bridge.tokens, root);
  return bridge.onTokens((tokens) => applyFrameTokens(tokens, root));
}

/**
 * The frame's own `prompt`/`confirm`, which a patched upstream client awaits in place of the
 * window's (`packages/client/scripts/plugin-frame-upstream.mjs` says why the window's are dead
 * here). Plain DOM, no React: it must exist before the upstream script evaluates, and it must not
 * depend on the plugin having mounted. Labels follow the message's script, since the plugin's
 * language state is its own.
 */
export type Dialogs = {
  prompt(message: string, defaultValue?: string): Promise<string | null>;
  confirm(message: string): Promise<boolean>;
};

export function installDialogs(): Dialogs {
  function open<T>(message: string, withInput: string | undefined, settle: (ok: boolean, value: string) => T): Promise<T> {
    return new Promise<T>((resolve) => {
      const zh = /[㐀-鿿]/.test(message);
      const overlay = document.createElement("div");
      overlay.setAttribute("role", "dialog");
      overlay.setAttribute("aria-modal", "true");
      overlay.setAttribute("data-testid", "cadre-frame-dialog");
      overlay.style.cssText = "position:fixed;inset:0;z-index:2147483000;display:flex;align-items:center;justify-content:center;background:rgba(15,15,20,.45);font:14px system-ui,sans-serif";
      // A plain block, not a `<form>`: a sandboxed frame without `allow-forms` swallows form
      // submission before any `submit` handler runs, so Enter and OK are wired by hand.
      const box = document.createElement("div");
      box.style.cssText = "min-width:280px;max-width:min(420px,90vw);background:#fff;color:#1a1a1f;border-radius:12px;padding:18px 20px;box-shadow:0 12px 40px rgba(0,0,0,.25);display:flex;flex-direction:column;gap:12px";
      const text = document.createElement("p");
      text.textContent = message;
      text.style.cssText = "margin:0;white-space:pre-wrap;line-height:1.45";
      box.append(text);
      let input: HTMLInputElement | undefined;
      if (withInput !== undefined) {
        input = document.createElement("input");
        input.type = "text";
        input.value = withInput;
        input.setAttribute("aria-label", message);
        input.style.cssText = "font:inherit;padding:8px 10px;border:1px solid #c9c9d2;border-radius:8px;outline-offset:2px";
        box.append(input);
      }
      const row = document.createElement("div");
      row.style.cssText = "display:flex;justify-content:flex-end;gap:8px";
      const cancel = document.createElement("button");
      cancel.type = "button";
      cancel.textContent = zh ? "取消" : "Cancel";
      cancel.style.cssText = "font:inherit;padding:7px 14px;border-radius:8px;border:1px solid #c9c9d2;background:#fff;cursor:pointer";
      const ok = document.createElement("button");
      ok.type = "button";
      ok.textContent = zh ? "确定" : "OK";
      ok.style.cssText = "font:inherit;padding:7px 14px;border-radius:8px;border:0;background:#6b5ce7;color:#fff;cursor:pointer";
      row.append(cancel, ok);
      box.append(row);
      overlay.append(box);
      const finish = (accepted: boolean) => {
        overlay.remove();
        resolve(settle(accepted, input?.value ?? ""));
      };
      ok.addEventListener("click", () => finish(true));
      cancel.addEventListener("click", () => finish(false));
      overlay.addEventListener("keydown", (event) => {
        if (event.key === "Escape") { event.preventDefault(); finish(false); }
        if (event.key === "Enter" && event.target === input) { event.preventDefault(); finish(true); }
      });
      document.body.append(overlay);
      (input ?? ok).focus();
      input?.select();
    });
  }
  return {
    prompt: (message, defaultValue = "") => open(message, defaultValue, (accepted, value) => (accepted ? value : null)),
    confirm: (message) => open(message, undefined, (accepted) => accepted),
  };
}

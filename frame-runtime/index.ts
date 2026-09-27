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
type Init = BridgeIdentity & { type: "cadre-plugin-bridge.init"; locale?: string };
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

export class CadreBridge {
  private port?: MessagePort;
  private identityValue?: BridgeIdentity;
  private localeValue?: string;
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

  /** Wait for the host's init message; only the parent may hand over the port. */
  async connect(): Promise<void> {
    if (this.port) return;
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
        this.identityValue = value as Init;
        this.localeValue = typeof value.locale === "string" ? value.locale : undefined;
        this.port = event.ports[0];
        this.port.onmessage = (reply) => this.receive(reply.data);
        this.port.start();
        window.addEventListener("pagehide", this.endDocument, { once: true });
        resolve();
      };
      window.addEventListener("message", receive);
    });
  }

  /** Host UI locale when this pane opened. Reopen the pane after changing the host language. */
  get locale(): string | undefined { return this.localeValue; }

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
    window.removeEventListener("pagehide", this.endDocument);
    this.port?.close();
    this.port = undefined;
    for (const pending of this.waiting.values()) {
      clearTimeout(pending.timer);
      pending.reject(new Error(`${this.label} closed.`));
    }
    this.waiting.clear();
  }

  private receive(raw: unknown): void {
    const reply = raw as Partial<Reply> | null;
    if (!reply || typeof reply.nonce !== "string") return;
    const pending = this.waiting.get(reply.nonce);
    if (!pending) return;
    this.waiting.delete(reply.nonce);
    clearTimeout(pending.timer);
    if (reply.type === "cadre-plugin-bridge.error") pending.reject(new Error(reply.message ?? "Plugin call failed."));
    else pending.resolve(reply.result ?? reply);
  }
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

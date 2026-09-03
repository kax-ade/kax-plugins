/**
 * The iframe half of the Asset Studio plugin: loads the upstream `dsh-game-asset-studio` client
 * bundle unchanged and gives it the small runtime it expects — a module loader, React, a snapshot
 * store, slots — with every remote call mapped onto CADRE's MessagePort bridge.
 */
import * as React from "react";
import * as ReactDOM from "react-dom";
import * as JsxRuntime from "react/jsx-runtime";
import { createRoot, type Root } from "react-dom/client";

export type {
  AnimationSpec,
  AssetCanvasDocument,
  AssetStudioProject,
  AssetStudioProjectSummary,
  AssetVersion,
} from "dsh-game-asset-studio/core";

const CHUNK_BYTES = 256 * 1024;
/** Slightly above the daemon's own 120 s service timeout, so its answer wins the race. */
const CALL_TIMEOUT_MS = 130_000;

type Identity = {
  pluginId: string; contributionId: string; instanceId: string;
  machineId: string; sessionId: string;
};
type Init = Identity & { type: "cadre-plugin-bridge.init" };
type Reply = Identity & {
  type: "cadre-plugin-bridge.result" | "cadre-plugin-bridge.error" | "cadre-plugin-bridge.blob.ack";
  nonce: string; result?: unknown; message?: string; blobId?: string; seq?: number;
};
type Pending = { resolve(value: unknown): void; reject(error: Error): void; timer: ReturnType<typeof setTimeout> };

/** `crypto.randomUUID` exists only in secure contexts, and WebKit does not grant one to an opaque
 *  loopback frame; `getRandomValues` is available everywhere. */
function randomId(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

class CadreBridge {
  private port?: MessagePort;
  private identity?: Identity;
  private readonly waiting = new Map<string, Pending>();

  /** Wait for the host's init message; only the parent may hand over the port. */
  async connect(): Promise<void> {
    if (this.port) return;
    await new Promise<void>((resolve) => {
      const receive = (event: MessageEvent<unknown>) => {
        if (event.source !== window.parent) return;
        const value = event.data as Partial<Init> | null;
        if (!value || value.type !== "cadre-plugin-bridge.init" || event.ports.length !== 1) return;
        const fields = [value.pluginId, value.contributionId, value.instanceId, value.machineId, value.sessionId];
        if (!fields.every((field) => typeof field === "string" && field.length > 0)) return;
        window.removeEventListener("message", receive);
        this.identity = value as Init;
        this.port = event.ports[0];
        this.port.onmessage = (reply) => this.receive(reply.data);
        this.port.start();
        resolve();
      };
      window.addEventListener("message", receive);
    });
  }

  get sessionId(): string { return this.identity?.sessionId ?? "cadre-session"; }

  private post(message: Record<string, unknown>, transfer: Transferable[] = []): Promise<unknown> {
    if (!this.port || !this.identity) return Promise.reject(new Error("CADRE plugin bridge is unavailable."));
    const nonce = randomId();
    const promise = new Promise<unknown>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.waiting.delete(nonce);
        reject(new Error("Asset Studio call timed out."));
      }, CALL_TIMEOUT_MS);
      this.waiting.set(nonce, { resolve, reject, timer });
    });
    this.port.postMessage({ nonce, ts: Date.now(), ...this.identity, ...message }, transfer);
    return promise;
  }

  call(method: string, params: unknown = {}): Promise<unknown> {
    return this.post({ type: "cadre-plugin-bridge.call", method, params });
  }

  /** Stage the image over the bridge in 256 KiB chunks, then ask the host to import it. */
  async upload(projectId: string, fileName: string, dataBase64: string): Promise<unknown> {
    const binary = Uint8Array.from(atob(dataBase64), (char) => char.charCodeAt(0));
    const blobId = randomId();
    for (let offset = 0, seq = 0; offset < binary.byteLength; offset += CHUNK_BYTES, seq += 1) {
      const bytes = binary.slice(offset, Math.min(offset + CHUNK_BYTES, binary.byteLength));
      await this.post({
        type: "cadre-plugin-bridge.blob", blobId, seq,
        final: offset + bytes.byteLength === binary.byteLength, chunk: bytes.buffer,
      }, [bytes.buffer]);
    }
    return this.call("upload", { projectId, fileName, blobId });
  }

  dispose(): void {
    this.port?.close();
    this.port = undefined;
    for (const pending of this.waiting.values()) {
      clearTimeout(pending.timer);
      pending.reject(new Error("Asset Studio closed."));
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

type SnapshotStore<T> = {
  getSnapshot(): T; subscribe(listener: () => void): () => void; set(next: T): void;
  update(mutator: (draft: T) => void): void;
};

function createSnapshotStore<T>(initial: T): SnapshotStore<T> {
  let value = initial;
  const listeners = new Set<() => void>();
  const publish = () => { for (const listener of listeners) listener(); };
  return {
    getSnapshot: () => value,
    subscribe: (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
    set: (next) => { value = next; publish(); },
    update: (mutator) => { const next = structuredClone(value); mutator(next); value = next; publish(); },
  };
}

type LoaderModule = { apply(context: unknown): Promise<() => Promise<void>> };
type DownloadToken = { token: string; filename: string; mime: string; byteLength: number; expiresAt: string };
type Materialized = { ok: true; value: { token: string; url: string; expiresAt: string; filename: string } } | { ok: false; error: unknown };

/**
 * The `remote.assetStudio` the upstream client calls. Plain forwards, except that download tokens
 * become `blob:` URLs created in *this* document (the host's would be refused at an opaque origin),
 * and a version's preview URL is cached until its token changes.
 */
function remoteFacade(bridge: CadreBridge) {
  const urls = new Set<string>();
  const previews = new Map<string, { token: string; url: string }>();
  const materialize = async (result: any): Promise<Materialized> => {
    if (!result?.ok) return result;
    const token = result.value as DownloadToken;
    const preview: any = await bridge.call("host.preview", { token });
    if (preview?.error) return { ok: false, error: preview.error };
    const url = URL.createObjectURL(new Blob([preview.bytes], { type: preview.mime ?? token.mime }));
    urls.add(url);
    return { ok: true, value: { token: token.token, url, expiresAt: token.expiresAt, filename: token.filename } };
  };
  const previewUrl = async (versionId: string, token: DownloadToken): Promise<string | undefined> => {
    const cached = previews.get(versionId);
    if (cached?.token === token.token) return cached.url;
    const hydrated = await materialize({ ok: true, value: token });
    if (!hydrated.ok) return cached?.url;
    if (cached) { URL.revokeObjectURL(cached.url); urls.delete(cached.url); }
    previews.set(versionId, { token: token.token, url: hydrated.value.url });
    return hydrated.value.url;
  };
  const invoke = async (method: string, request: unknown = {}) => {
    try {
      const result: any = await bridge.call(method, request);
      if (method === "getProject" && result?.ok) {
        const { project, previews: tokens } = result.value;
        await Promise.all(Object.entries(tokens ?? {}).map(async ([versionId, token]) => {
          const url = await previewUrl(versionId, token as DownloadToken);
          if (url && project.versions[versionId]) project.versions[versionId].previewUrl = url;
        }));
        return { ok: true, value: project };
      }
      if (["downloadToken", "export", "exportPack"].includes(method)) return materialize(result);
      return result;
    } catch (error) {
      return { ok: false, error: { code: "CADRE_BRIDGE", message: error instanceof Error ? error.message : String(error) } };
    }
  };
  const methods = ["readiness", "listProjects", "createProject", "getProject", "renameProject", "archiveProject",
    "saveCanvas", "startOperation", "createAsset", "editAsset", "getOperation", "cancelOperation", "accept",
    "export", "exportPack", "downloadToken"];
  const assetStudio: Record<string, (...args: any[]) => Promise<unknown>> = {};
  for (const method of methods) assetStudio[method] = (_session: string, request?: unknown) => invoke(method, request);
  assetStudio.upload = (_session: string, request: any) => bridge.upload(request.projectId, request.fileName, request.dataBase64);
  const revokeAll = () => { for (const url of urls) URL.revokeObjectURL(url); urls.clear(); previews.clear(); };
  return { assetStudio, revokeAll };
}

/**
 * The upstream client (`dsh-game-asset-studio/client`) is a side-effect script: it calls
 * `window.__ModuleLoader__.load({ factory })` as it runs. It is shipped as a *second* inline module
 * script after this one (`vite.plugin.config.ts` appends it verbatim), so the loader has to exist
 * synchronously at import time -- not behind an `await`, and not through a dynamic `import()`, which
 * a single-file build would hoist to run before anything here did.
 */
const REGISTER_TIMEOUT_MS = 10_000;

/**
 * The frame's own `prompt`/`confirm`, which the patched upstream client awaits in place of the
 * window's (`scripts/plugin-frame-upstream.mjs` says why the window's are dead here). Plain DOM,
 * no React: it must exist before the upstream script evaluates, and it must not depend on the
 * studio having mounted. Labels follow the message's script, since the studio's language state is
 * its own.
 */
type Dialogs = {
  prompt(message: string, defaultValue?: string): Promise<string | null>;
  confirm(message: string): Promise<boolean>;
};
function installDialogs(): Dialogs {
  function open<T>(message: string, withInput: string | undefined, settle: (ok: boolean, value: string) => T): Promise<T> {
    return new Promise<T>((resolve) => {
      const zh = /[\u3400-\u9fff]/.test(message);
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
(window as any).__cadreDialogs = installDialogs();
const registered = new Promise<LoaderModule>((resolve) => {
  (window as any).__ModuleLoader__ = {
    load({ factory }: { factory(require: (id: string) => unknown): LoaderModule }) {
      resolve(factory((id) => ({ react: React, "react-dom": ReactDOM, "react/jsx-runtime": JsxRuntime,
        "@deepseek-ai/dsh-client-runtime/client": { createSnapshotStore } })[id]));
    },
  };
});

export async function mountAssetStudio(element: HTMLElement): Promise<() => void> {
  const bridge = new CadreBridge();
  await bridge.connect();
  const { assetStudio, revokeAll } = remoteFacade(bridge);
  const loaded = await Promise.race([
    registered,
    new Promise<never>((_, reject) => setTimeout(() => reject(new Error("Asset Studio bundle did not register.")), REGISTER_TIMEOUT_MS)),
  ]);

  const root: Root = createRoot(element);
  const effects: Array<() => void | Promise<void>> = [];
  let open: ((sessionId: string) => void) | undefined;
  const remote = { assetStudio, $mount: async () => () => {} };
  const context: any = {
    remote,
    sessions: { scope: () => ({ get: () => ({ send: (text: string) => bridge.call("host.sendAgent", { text }) }) }) },
    inject: (_deps: string[], callback: (scope: unknown) => void) => callback(context),
    effect: (setup: () => () => void | Promise<void>) => { effects.push(setup()); },
    slots: {
      inject: (_name: string, register: () => () => void) => register(),
      register: (declaration: any, Component: React.ComponentType<any>) => {
        const injected = declaration.inject();
        if (declaration.name === "conversation.session.header.actions") open = injected.openStudio;
        if (declaration.name === "shell.overlay") {
          const store = injected.hooks.assetStudioOverlay as SnapshotStore<unknown>;
          const useAssetStudioOverlay = (selector: (state: unknown) => unknown) =>
            React.useSyncExternalStore(store.subscribe, () => selector(store.getSnapshot()));
          const closeStudio = () => { injected.closeStudio(); void bridge.call("host.close"); };
          root.render(React.createElement(Component, { ...injected, useAssetStudioOverlay, closeStudio }));
        }
        return () => {};
      },
    },
  };
  const disposeUpstream = await loaded.apply(context);
  open?.(bridge.sessionId);
  return () => {
    void disposeUpstream();
    for (const dispose of effects.reverse()) void dispose();
    revokeAll();
    root.unmount();
    bridge.dispose();
  };
}
